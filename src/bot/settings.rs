//! Inline settings menu (UX design borrowed from the my_settlement bot:
//! data-driven buttons like "🔎 Исправление: ✅", toggle-in-renderer,
//! refresh via edit_message_text, toasts on callback answers).
//!
//! Backend notes: callback actions are parsed into a typed enum, button
//! presses are allowed to chat administrators only, and re-rendering is
//! idempotent ("message is not modified" is treated as success).

use frankenstein::methods::{
    AnswerCallbackQueryParams, DeleteMessageParams, EditMessageTextParams, GetChatMemberParams,
    SendMessageParams,
};
use frankenstein::types::{
    Chat, ChatMember, InlineKeyboardButton, InlineKeyboardMarkup, ReplyMarkup, ReplyParameters,
    User,
};
use frankenstein::AsyncTelegramApi;
use frankenstein::ParseMode;
use tracing::warn;

use crate::layouts::Lang;
use crate::state::AppState;
use crate::storage::ChatSettings;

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

fn button(text: &str, data: &str) -> InlineKeyboardButton {
    InlineKeyboardButton::builder()
        .text(text)
        .callback_data(data)
        .build()
}

fn keyboard(rows: Vec<Vec<InlineKeyboardButton>>) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup {
        inline_keyboard: rows,
        force_reply: None,
    }
}

fn is_group_chat(chat: &Chat) -> bool {
    matches!(
        chat.type_field,
        frankenstein::types::ChatType::Group | frankenstein::types::ChatType::Supergroup
    )
}

/// Send a fresh settings menu as a reply (invoked by /settings or the
/// "настройки" text alias).
pub async fn send_menu(state: &AppState, chat: &Chat, reply_to: Option<i32>) {
    let settings = state
        .storage
        .chat_settings(chat.id)
        .await
        .unwrap_or_default();
    let is_group = is_group_chat(chat);
    let (text, markup) = root_view(&settings, &state.cfg.enabled_langs, is_group);
    let params = SendMessageParams::builder()
        .chat_id(chat.id)
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(ReplyMarkup::InlineKeyboardMarkup(markup))
        .reply_parameters(ReplyParameters {
            message_id: reply_to,
            chat_id: None,
            ephemeral_message_id: None,
            allow_sending_without_reply: Some(true),
            quote: None,
            quote_parse_mode: None,
            quote_entities: None,
            quote_position: None,
            checklist_task_id: None,
            poll_option_id: None,
        })
        .disable_notification(true)
        .build();
    if let Err(e) = state.api.send_message(&params).await {
        warn!(error = %e, "failed to send settings menu");
    }
}

fn root_view(
    settings: &ChatSettings,
    enabled: &[Lang],
    is_group: bool,
) -> (String, InlineKeyboardMarkup) {
    let on = settings.enabled;
    let replace = settings.replace_messages;
    let effective = effective_langs(settings, enabled);
    let label = langs_label(&effective, enabled);
    let mut text = format!(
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
    if is_group {
        text.push_str(&format!(
            "\n✂️ Замена сообщений: {} <b>{}</b>",
            if replace { "✅" } else { "☑️" },
            if replace {
                "Включена"
            } else {
                "Выключена"
            },
        ));
    }
    let mut rows = vec![
        vec![button(
            if on {
                "🔎 Исправление: ✅"
            } else {
                "🔎 Исправление: ☑️"
            },
            "s:onoff",
        )],
        vec![button(format!("🎯 Языки: {label}").as_str(), "s:langs")],
    ];
    if is_group {
        rows.push(vec![button(
            if replace {
                "✂️ Замена сообщений: ✅"
            } else {
                "✂️ Замена сообщений: ☑️"
            },
            "s:replace",
        )]);
    }
    rows.push(vec![button("📊 Статистика", "s:stats")]);
    rows.push(vec![button("🗑 Закрыть", "s:close")]);
    (text, keyboard(rows))
}

/// The per-chat correction statistics view: total count, a per-layout-pair
/// breakdown with inline bars, and when the last correction fired.
fn stats_view(
    stats: &[(String, i64)],
    total: i64,
    last_correction_at: Option<&str>,
) -> (String, InlineKeyboardMarkup) {
    let mut text = format!("📊 <b>Статистика чата</b>\nПодсказок всего: <b>{total}</b>");
    if let Some(last) = last_correction_at {
        text.push_str(&format!("\nПоследняя: <b>{last}</b> UTC"));
    }
    if stats.is_empty() {
        text.push_str(
            "\n\nПока пусто — исправлю чью-нибудь раскладку, и здесь появится статистика.",
        );
    } else {
        let max = stats.iter().map(|(_, c)| *c).max().unwrap_or(0);
        text.push_str("\n\n<b>По направлениям:</b>");
        for (pair, count) in stats {
            text.push_str(&format!("\n{} {} <b>{count}</b>", pair, bar(*count, max),));
        }
    }
    let markup = keyboard(vec![vec![button("↩️ Назад", "s:menu")]]);
    (text, markup)
}

/// A tiny inline bar for the stats view, scaled to the largest count.
fn bar(count: i64, max: i64) -> String {
    if max <= 0 || count <= 0 {
        return String::new();
    }
    let width = ((count as f64 / max as f64) * 10.0).ceil().max(1.0) as usize;
    "█".repeat(width.min(10))
}

fn langs_view(settings: &ChatSettings, enabled: &[Lang]) -> (String, InlineKeyboardMarkup) {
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
        row.push(button(
            format!("{mark} {}", lang_label(*lang)).as_str(),
            format!("s:lang:{}", lang.code()).as_str(),
        ));
        if row.len() == 2 {
            rows.push(std::mem::take(&mut row));
        }
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows.push(vec![
        button("↩️ Назад", "s:menu"),
        button("🔀 Переключить всё", "s:flip"),
    ]);
    (text, keyboard(rows))
}

/// Edit the settings menu message in place. Editing with identical content
/// is a normal outcome, not an error.
async fn refresh(
    state: &AppState,
    chat_id: i64,
    message_id: i32,
    text: String,
    markup: InlineKeyboardMarkup,
) {
    let params = EditMessageTextParams::builder()
        .chat_id(chat_id)
        .message_id(message_id)
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(markup)
        .build();
    if let Err(e) = state.api.edit_message_text(&params).await {
        // Editing with identical content is a normal outcome, not an error.
        if !e.to_string().contains("message is not modified") {
            warn!(error = %e, "failed to refresh settings menu");
        }
    }
}

/// Typed callback actions for the settings menu. Callback data format:
/// `s:<action>[:<argument>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    ToggleEnabled,
    ToggleReplacement,
    OpenLangs,
    ToggleLang(Lang),
    FlipAll,
    Stats,
    Root,
    Close,
}

fn parse_action(data: &str) -> Option<MenuAction> {
    let parts: Vec<&str> = data.split(':').collect();
    if parts.first() != Some(&"s") || parts.len() < 2 {
        return None;
    }
    match parts[1] {
        "onoff" => Some(MenuAction::ToggleEnabled),
        "replace" => Some(MenuAction::ToggleReplacement),
        "langs" => Some(MenuAction::OpenLangs),
        "flip" => Some(MenuAction::FlipAll),
        "stats" => Some(MenuAction::Stats),
        "menu" => Some(MenuAction::Root),
        "close" => Some(MenuAction::Close),
        "lang" => Some(MenuAction::ToggleLang(parts.get(2)?.parse::<Lang>().ok()?)),
        _ => None,
    }
}

/// Callback entry point for the settings menu.
pub async fn settings_callback(state: &AppState, q: &frankenstein::types::CallbackQuery) {
    let Some(data) = q.data.as_deref() else {
        return;
    };
    let Some(message) = q.message.as_ref().and_then(|m| match m {
        frankenstein::types::MaybeInaccessibleMessage::Message(m) => Some((**m).clone()),
        _ => None,
    }) else {
        return;
    };
    let Some(action) = parse_action(data) else {
        let params = AnswerCallbackQueryParams::builder()
            .callback_query_id(q.id.clone())
            .text("⚠️ Неизвестное действие")
            .show_alert(true)
            .build();
        if let Err(e) = state.api.answer_callback_query(&params).await {
            warn!(error = %e, "answer_callback_query failed");
        }
        return;
    };
    // Chat settings may only be changed by chat administrators (in private
    // chats the user is effectively the owner).
    if !can_manage_settings(state, &message.chat, &q.from).await {
        let params = AnswerCallbackQueryParams::builder()
            .callback_query_id(q.id.clone())
            .text("⚠️ Настройки может изменить только администратор")
            .show_alert(true)
            .build();
        if let Err(e) = state.api.answer_callback_query(&params).await {
            warn!(error = %e, "answer_callback_query failed");
        }
        return;
    }

    let chat_id = message.chat.id;
    let menu_message_id = message.message_id;
    let enabled_langs = state.cfg.enabled_langs.clone();
    let settings = state
        .storage
        .chat_settings(chat_id)
        .await
        .unwrap_or_default();

    match action {
        MenuAction::ToggleEnabled => {
            let enabled = !settings.enabled;
            if let Err(e) = state.storage.set_enabled(chat_id, enabled).await {
                error_answer(state, q, e).await;
                return;
            }
            let settings = state
                .storage
                .chat_settings(chat_id)
                .await
                .unwrap_or_default();
            let (text, markup) = root_view(&settings, &enabled_langs, is_group_chat(&message.chat));
            refresh(state, chat_id, menu_message_id, text, markup).await;
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
                .text(format!(
                    "🔎 Исправление раскладки > {}",
                    if enabled {
                        "Включено"
                    } else {
                        "Выключено"
                    }
                ))
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
        }
        MenuAction::ToggleReplacement => {
            let replace = !settings.replace_messages;
            if let Err(e) = state.storage.set_replace_messages(chat_id, replace).await {
                error_answer(state, q, e).await;
                return;
            }
            let settings = state
                .storage
                .chat_settings(chat_id)
                .await
                .unwrap_or_default();
            let (text, markup) = root_view(&settings, &enabled_langs, is_group_chat(&message.chat));
            refresh(state, chat_id, menu_message_id, text, markup).await;
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
                .text(format!(
                    "✂️ Замена сообщений > {}",
                    if replace {
                        "Включена"
                    } else {
                        "Выключена"
                    }
                ))
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
        }
        MenuAction::Stats => {
            let stats = state.storage.pair_stats(chat_id).await.unwrap_or_default();
            let (text, markup) = stats_view(
                &stats,
                settings.corrections,
                settings.last_correction_at.as_deref(),
            );
            refresh(state, chat_id, menu_message_id, text, markup).await;
        }
        MenuAction::OpenLangs | MenuAction::Root => {
            let (text, markup) = if action == MenuAction::Root {
                root_view(&settings, &enabled_langs, is_group_chat(&message.chat))
            } else {
                langs_view(&settings, &enabled_langs)
            };
            refresh(state, chat_id, menu_message_id, text, markup).await;
        }
        MenuAction::ToggleLang(lang) => {
            let (settings, toast) =
                match toggle_lang(state, chat_id, &settings, &enabled_langs, lang).await {
                    Ok(result) => result,
                    Err(e) => {
                        error_answer(state, q, e).await;
                        return;
                    }
                };
            let (text, markup) = langs_view(&settings, &enabled_langs);
            refresh(state, chat_id, menu_message_id, text, markup).await;
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
                .text(toast)
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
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
            if let Err(e) = state.storage.set_langs(chat_id, new_langs.as_deref()).await {
                error_answer(state, q, e).await;
                return;
            }
            let settings = state
                .storage
                .chat_settings(chat_id)
                .await
                .unwrap_or_default();
            let (text, markup) = langs_view(&settings, &enabled_langs);
            refresh(state, chat_id, menu_message_id, text, markup).await;
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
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
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
        }
        MenuAction::Close => {
            let params = DeleteMessageParams::builder()
                .chat_id(chat_id)
                .message_id(menu_message_id)
                .build();
            if let Err(e) = state.api.delete_message(&params).await {
                warn!(error = %e, "failed to delete settings menu");
            }
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
                .text("⚙️ Закрыто")
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
        }
    }
}

/// Whether the user may change chat settings: chat administrators only
/// (in private chats the user is effectively the owner).
pub(crate) async fn can_manage_settings(state: &AppState, chat: &Chat, user: &User) -> bool {
    if matches!(chat.type_field, frankenstein::types::ChatType::Private) {
        return true;
    }
    let params = GetChatMemberParams::builder()
        .chat_id(chat.id)
        .user_id(user.id)
        .build();
    match state.api.get_chat_member(&params).await {
        Ok(resp) => matches!(
            resp.result,
            ChatMember::Creator(_) | ChatMember::Administrator(_)
        ),
        Err(e) => {
            warn!(error = %e, "get_chat_member failed; denying settings access");
            false
        }
    }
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

async fn error_answer(state: &AppState, q: &frankenstein::types::CallbackQuery, e: anyhow::Error) {
    warn!(error = %e, "settings update failed");
    let params = AnswerCallbackQueryParams::builder()
        .callback_query_id(q.id.clone())
        .text("⚠️ Не удалось сохранить настройку")
        .show_alert(true)
        .build();
    if let Err(e) = state.api.answer_callback_query(&params).await {
        warn!(error = %e, "answer_callback_query failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_action_accepts_all_buttons() {
        assert_eq!(parse_action("s:onoff"), Some(MenuAction::ToggleEnabled));
        assert_eq!(parse_action("s:langs"), Some(MenuAction::OpenLangs));
        assert_eq!(parse_action("s:menu"), Some(MenuAction::Root));
        assert_eq!(parse_action("s:flip"), Some(MenuAction::FlipAll));
        assert_eq!(
            parse_action("s:replace"),
            Some(MenuAction::ToggleReplacement)
        );
        assert_eq!(parse_action("s:close"), Some(MenuAction::Close));
    }

    #[test]
    fn parse_action_parses_lang_with_argument() {
        assert_eq!(
            parse_action("s:lang:ru"),
            Some(MenuAction::ToggleLang(Lang::Ru))
        );
        assert_eq!(
            parse_action("s:lang:he"),
            Some(MenuAction::ToggleLang(Lang::He))
        );
    }

    #[test]
    fn parse_action_rejects_garbage() {
        assert_eq!(parse_action("settings:onoff"), None);
        assert_eq!(parse_action("s:lang:notalang"), None);
        assert_eq!(parse_action("s:unknown"), None);
        assert_eq!(parse_action("s:lang"), None);
        assert_eq!(parse_action(""), None);
    }
}
