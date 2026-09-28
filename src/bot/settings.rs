//! Inline settings menu (UX design borrowed from the my_settlement bot:
//! data-driven buttons like "🔎 Исправление: ✅", toggle-in-renderer,
//! refresh via edit_message_text, toasts on callback answers).
//!
//! Backend differences: callback data carries the menu owner's id (only the
//! invoker can press the buttons), callback actions are parsed into a typed
//! enum, and re-rendering is idempotent ("message is not modified" is
//! treated as success).

use teloxide::prelude::*;
use teloxide::types::{
    InlineKeyboardButton, InlineKeyboardMarkup, MessageId, ParseMode, ReplyParameters,
};
use tracing::warn;

use crate::layouts::Lang;
use crate::state::AppState;
use crate::storage::ChatSettings;

use super::ThrottledBot;

fn lang_label(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "🇬🇧 en",
        Lang::Ru => "🇷🇺 ru",
        Lang::Uk => "🇺🇦 uk",
        Lang::De => "🇩🇪 de",
        Lang::Fr => "🇫🇷 fr",
        Lang::Es => "🇪🇸 es",
        Lang::It => "🇮🇹 it",
        Lang::He => "🇮🇱 he",
    }
}

/// The languages the chat's selection actually resolves to, clipped to the
/// globally enabled set.
fn effective_langs(settings: &ChatSettings, enabled: &[Lang]) -> Vec<Lang> {
    match &settings.langs {
        None => enabled.to_vec(),
        Some(list) => list
            .iter()
            .filter(|l| enabled.contains(l))
            .copied()
            .collect(),
    }
}

fn langs_label(effective: &[Lang], enabled: &[Lang]) -> String {
    if effective.is_empty() {
        return "ничего".into();
    }
    if effective.len() == enabled.len() {
        return "все".into();
    }
    effective
        .iter()
        .map(|l| l.code())
        .collect::<Vec<_>>()
        .join(", ")
}

fn lang_selected(settings: &ChatSettings, lang: Lang) -> bool {
    settings
        .langs
        .as_ref()
        .is_none_or(|langs| langs.contains(&lang))
}

/// Send a fresh settings menu as a reply (invoked by /settings or the
/// "настройки" text alias).
pub async fn send_menu(
    bot: ThrottledBot,
    state: AppState,
    chat_id: ChatId,
    reply_to: Option<MessageId>,
    uid: u64,
) -> ResponseResult<()> {
    let settings = state
        .storage
        .chat_settings(chat_id.0)
        .await
        .unwrap_or_default();
    let (text, markup) = root_view(&settings, &state.cfg.enabled_langs, uid);
    let mut request = bot
        .send_message(chat_id, text)
        .parse_mode(ParseMode::Html)
        .reply_markup(markup);
    if let Some(message_id) = reply_to {
        request = request.reply_parameters(ReplyParameters::new(message_id));
    }
    request.disable_notification(true).await?;
    Ok(())
}

fn root_view(
    settings: &ChatSettings,
    enabled: &[Lang],
    uid: u64,
) -> (String, InlineKeyboardMarkup) {
    let on = settings.enabled;
    let effective = effective_langs(settings, enabled);
    let label = langs_label(&effective, enabled);
    let text = format!(
        "⚙️ <b>Настройки</b>\n\n\
         🔎 Исправление раскладки: {} <b>{}</b>\n\
         🎯 Целевые языки: <b>{}</b>",
        if on { "✅" } else { "☑️" },
        if on {
            "Включено"
        } else {
            "Выключено"
        },
        label,
    );
    let markup = InlineKeyboardMarkup::new(vec![
        vec![InlineKeyboardButton::callback(
            if on {
                "🔎 Исправление: ✅"
            } else {
                "🔎 Исправление: ☑️"
            },
            format!("s:onoff:{uid}"),
        )],
        vec![InlineKeyboardButton::callback(
            format!("🎯 Языки: {label}"),
            format!("s:langs:{uid}"),
        )],
        vec![InlineKeyboardButton::callback(
            "🗑 Закрыть",
            format!("s:close:{uid}"),
        )],
    ]);
    (text, markup)
}

fn langs_view(
    settings: &ChatSettings,
    enabled: &[Lang],
    uid: u64,
) -> (String, InlineKeyboardMarkup) {
    let text = "🎯 <b>Целевые языки</b>\n\n\
                В какие языки переводить в этом чате.\n\
                «Переключить всё» инвертирует выбор целиком."
        .to_string();
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    let mut row: Vec<InlineKeyboardButton> = Vec::new();
    for lang in enabled {
        let mark = if lang_selected(settings, *lang) {
            "✅"
        } else {
            "▫️"
        };
        row.push(InlineKeyboardButton::callback(
            format!("{mark} {}", lang_label(*lang)),
            format!("s:lang:{}:{uid}", lang.code()),
        ));
        if row.len() == 2 {
            rows.push(std::mem::take(&mut row));
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows.push(vec![
        InlineKeyboardButton::callback("↩️ Назад", format!("s:menu:{uid}")),
        InlineKeyboardButton::callback("🔀 Переключить всё", format!("s:flip:{uid}")),
    ]);
    (text, InlineKeyboardMarkup::new(rows))
}

async fn refresh(
    bot: &ThrottledBot,
    chat_id: ChatId,
    message_id: MessageId,
    text: String,
    markup: InlineKeyboardMarkup,
) {
    if let Err(e) = bot
        .edit_message_text(chat_id, message_id, text)
        .parse_mode(ParseMode::Html)
        .reply_markup(markup)
        .await
    {
        // Editing with identical content is a normal outcome, not an error.
        if !e.to_string().contains("message is not modified") {
            warn!(error = %e, "failed to refresh settings menu");
        }
    }
}

/// Typed callback actions for the settings menu. Callback data format:
/// `s:<action>[:<argument>]:<uid>` — the menu owner id is always the last
/// segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    ToggleEnabled,
    OpenLangs,
    ToggleLang(Lang),
    FlipAll,
    Root,
    Close,
}

fn parse_action(data: &str) -> Option<(MenuAction, u64)> {
    let parts: Vec<&str> = data.split(':').collect();
    if parts.first() != Some(&"s") || parts.len() < 3 {
        return None;
    }
    let uid = parts.last()?.parse::<u64>().ok()?;
    let action = match parts[1] {
        "onoff" => MenuAction::ToggleEnabled,
        "langs" => MenuAction::OpenLangs,
        "flip" => MenuAction::FlipAll,
        "menu" => MenuAction::Root,
        "close" => MenuAction::Close,
        "lang" => MenuAction::ToggleLang(parts.get(2)?.parse::<Lang>().ok()?),
        _ => return None,
    };
    Some((action, uid))
}

/// Callback entry point for the settings menu.
pub async fn settings_callback(
    bot: ThrottledBot,
    state: AppState,
    q: CallbackQuery,
) -> ResponseResult<()> {
    let Some(data) = q.data.as_deref() else {
        return Ok(());
    };
    let Some(message) = q
        .message
        .as_ref()
        .and_then(|m| m.regular_message().cloned())
    else {
        return Ok(());
    };
    let Some((action, uid)) = parse_action(data) else {
        bot.answer_callback_query(q.id.clone())
            .text("⚠️ Неизвестное действие")
            .show_alert(true)
            .await?;
        return Ok(());
    };
    // Only the user who opened the menu can press its buttons.
    if q.from.id.0 != uid {
        bot.answer_callback_query(q.id.clone())
            .text("⚠️ Это меню другого пользователя")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    let chat_id = message.chat.id;
    let menu_message_id = message.id;
    let enabled_langs = state.cfg.enabled_langs.as_slice();
    let settings = state
        .storage
        .chat_settings(chat_id.0)
        .await
        .unwrap_or_default();

    match action {
        MenuAction::ToggleEnabled => {
            let enabled = !settings.enabled;
            if let Err(e) = state.storage.set_enabled(chat_id.0, enabled).await {
                return error_answer(&bot, &q, e).await;
            }
            let settings = state
                .storage
                .chat_settings(chat_id.0)
                .await
                .unwrap_or_default();
            let (text, markup) = root_view(&settings, enabled_langs, uid);
            refresh(&bot, chat_id, menu_message_id, text, markup).await;
            bot.answer_callback_query(q.id.clone())
                .text(format!(
                    "🔎 Исправление раскладки > {}",
                    if enabled {
                        "Включено"
                    } else {
                        "Выключено"
                    }
                ))
                .await?;
        }
        MenuAction::OpenLangs | MenuAction::Root => {
            let (text, markup) = if action == MenuAction::Root {
                root_view(&settings, enabled_langs, uid)
            } else {
                langs_view(&settings, enabled_langs, uid)
            };
            refresh(&bot, chat_id, menu_message_id, text, markup).await;
        }
        MenuAction::ToggleLang(lang) => {
            let (settings, toast) =
                match toggle_lang(&state, chat_id.0, &settings, enabled_langs, lang).await {
                    Ok(result) => result,
                    Err(e) => return error_answer(&bot, &q, e).await,
                };
            let (text, markup) = langs_view(&settings, enabled_langs, uid);
            refresh(&bot, chat_id, menu_message_id, text, markup).await;
            bot.answer_callback_query(q.id.clone()).text(toast).await?;
        }
        MenuAction::FlipAll => {
            // Invert the checkboxes: "all selected" (no restriction) flips to
            // "none selected", a partial set flips to its complement.
            let new_langs = match &settings.langs {
                None => Some(Vec::new()),
                Some(list) => {
                    let complement: Vec<Lang> = enabled_langs
                        .iter()
                        .copied()
                        .filter(|l| !list.contains(l))
                        .collect();
                    if complement.is_empty() {
                        None
                    } else {
                        Some(complement)
                    }
                }
            };
            if let Err(e) = state
                .storage
                .set_langs(chat_id.0, new_langs.as_deref())
                .await
            {
                return error_answer(&bot, &q, e).await;
            }
            let settings = state
                .storage
                .chat_settings(chat_id.0)
                .await
                .unwrap_or_default();
            let (text, markup) = langs_view(&settings, enabled_langs, uid);
            refresh(&bot, chat_id, menu_message_id, text, markup).await;
            bot.answer_callback_query(q.id.clone())
                .text(match &settings.langs {
                    None => "🌍 Выбраны все языки".to_string(),
                    Some(langs) if langs.is_empty() => {
                        "🌙 Все языки сняты — исправления по языкам выключены".to_string()
                    }
                    Some(langs) => {
                        let codes = langs
                            .iter()
                            .map(|l| l.code())
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("🔀 Инвертировано: {codes}")
                    }
                })
                .await?;
        }
        MenuAction::Close => {
            if let Err(e) = bot.delete_message(chat_id, menu_message_id).await {
                warn!(error = %e, "failed to delete settings menu");
            }
            bot.answer_callback_query(q.id.clone())
                .text("⚙️ Закрыто")
                .await?;
        }
    }
    Ok(())
}

/// Toggle one language in the chat's target-language restriction.
/// Returns the updated settings and a toast text.
async fn toggle_lang(
    state: &AppState,
    chat_id: i64,
    settings: &ChatSettings,
    enabled: &[Lang],
    lang: Lang,
) -> Result<(ChatSettings, String), anyhow::Error> {
    let code = lang.code();
    // In "all" mode (langs = None) deselecting one language starts the
    // restriction with everything else.
    let (new_langs, toast) = match &settings.langs {
        None => (
            Some(
                enabled
                    .iter()
                    .copied()
                    .filter(|l| *l != lang)
                    .collect::<Vec<_>>(),
            ),
            format!("🎯 {code}: убран"),
        ),
        Some(list) => {
            let mut langs = list.clone();
            if let Some(pos) = langs.iter().position(|l| *l == lang) {
                langs.remove(pos);
                // An empty selection is a valid state ("переводим никуда"),
                // matching the Переключить-всё semantics.
                (Some(langs), format!("🎯 {code}: убран"))
            } else {
                langs.push(lang);
                langs.sort();
                langs.dedup();
                if langs.len() == enabled.len() {
                    (None, format!("🎯 {code}: добавлен — перевод во все"))
                } else {
                    (Some(langs), format!("🎯 {code}: добавлен"))
                }
            }
        }
    };
    state
        .storage
        .set_langs(chat_id, new_langs.as_deref())
        .await?;
    let settings = state.storage.chat_settings(chat_id).await?;
    Ok((settings, toast))
}

async fn error_answer(
    bot: &ThrottledBot,
    q: &CallbackQuery,
    e: anyhow::Error,
) -> ResponseResult<()> {
    warn!(error = %e, "settings update failed");
    bot.answer_callback_query(q.id.clone())
        .text("⚠️ Не удалось сохранить настройку")
        .show_alert(true)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_action_accepts_all_buttons() {
        assert_eq!(
            parse_action("s:onoff:123"),
            Some((MenuAction::ToggleEnabled, 123))
        );
        assert_eq!(
            parse_action("s:langs:123"),
            Some((MenuAction::OpenLangs, 123))
        );
        assert_eq!(parse_action("s:menu:123"), Some((MenuAction::Root, 123)));
        assert_eq!(parse_action("s:flip:123"), Some((MenuAction::FlipAll, 123)));
        assert_eq!(parse_action("s:close:123"), Some((MenuAction::Close, 123)));
    }

    #[test]
    fn parse_action_parses_lang_with_argument() {
        // The language code sits between the action and the owner id.
        assert_eq!(
            parse_action("s:lang:ru:123"),
            Some((MenuAction::ToggleLang(Lang::Ru), 123))
        );
        assert_eq!(
            parse_action("s:lang:he:18446744073709551615"),
            Some((MenuAction::ToggleLang(Lang::He), u64::MAX))
        );
    }

    #[test]
    fn parse_action_rejects_garbage() {
        assert_eq!(parse_action("settings:onoff:1"), None);
        assert_eq!(parse_action("s:lang:notalang:1"), None);
        assert_eq!(parse_action("s:onoff:notanumber"), None);
        assert_eq!(parse_action("s:lang:ru"), None);
        assert_eq!(parse_action(""), None);
    }
}
