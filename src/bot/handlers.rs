//! Update handlers: commands and message analysis.

use std::sync::atomic::Ordering;

use teloxide::prelude::*;
use teloxide::types::{ChatKind, LinkPreviewOptions, ParseMode, User};
use teloxide::utils::command::BotCommands;
use tracing::{debug, info, warn};

use crate::layouts::Lang;
use crate::state::AppState;

use super::ThrottledBot;

/// Max reply length with a safety margin for the template (Telegram limit
/// is 4096).
const MAX_REPLY_CHARS: usize = 4000;

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase", description = "Команды:")]
pub enum Command {
    #[command(description = "что делает этот бот")]
    Start,
    #[command(description = "справка")]
    Help,
    #[command(description = "настройки этого чата")]
    Settings,
    #[command(description = "включить исправление раскладки в этом чате")]
    On,
    #[command(description = "выключить исправление в этом чате")]
    Off,
    #[command(description = "статус этого чата")]
    Status,
    #[command(description = "перевести вручную: /l nt,y или ответьте /l на сообщение")]
    L(String),
}

pub async fn command(
    bot: ThrottledBot,
    state: AppState,
    msg: Message,
    cmd: Command,
) -> ResponseResult<()> {
    state.metrics.commands.fetch_add(1, Ordering::Relaxed);
    let chat_id = msg.chat.id;
    if let Command::Settings = cmd {
        return crate::bot::settings::send_menu(bot, state, chat_id, Some(msg.id)).await;
    }
    let answer = match cmd {
        Command::Start | Command::Help => Ok(help_text()),
        Command::Settings => unreachable!("handled above"),
        Command::On | Command::Off => {
            // /on and /off change chat settings — administrators only.
            if !can_change_settings(&bot, &msg).await {
                Ok("⚠️ Настройки может изменить только администратор.".into())
            } else {
                let on = matches!(cmd, Command::On);
                match state.storage.set_enabled(chat_id.0, on).await {
                    Ok(()) => Ok(if on {
                        "✅ Включено: буду подсказывать переводы раскладки в этом чате.".into()
                    } else {
                        "🔕 Выключено: больше не пишу в этом чате (/on — вернуть).".into()
                    }),
                    Err(e) => {
                        warn!(error = %e, "set_enabled failed");
                        Err("⚠️ Не удалось сохранить настройку, попробуйте позже.".to_string())
                    }
                }
            }
        }
        Command::Status => {
            let text = match state.storage.chat_settings(chat_id.0).await {
                Ok(s) => {
                    let langs = match &s.langs {
                        Some(l) => l.iter().map(|x| x.code()).collect::<Vec<_>>().join(", "),
                        None => "Все (по умолчанию)".into(),
                    };
                    format!(
                        "⚙️ Статус этого чата:\n— исправление: {}\n— замена сообщений: {}\n— целевые языки: {}\n— подсказок отправлено: {}\n\nИзменить настройки: /settings",
                        if s.enabled { "Включено" } else { "Выключено" },
                        if s.replace_messages {
                            "Включена"
                        } else {
                            "Выключена"
                        },
                        langs,
                        s.corrections
                    )
                }
                Err(e) => {
                    warn!(error = %e, "chat_settings failed");
                    "⚠️ Не удалось прочитать настройки.".to_string()
                }
            };
            Ok(text)
        }
        Command::L(args) => handle_l(&state, &msg, args.trim()).await,
    };
    let text = match answer {
        Ok(text) | Err(text) => text,
    };
    bot.send_message(chat_id, text).await?;
    Ok(())
}

/// `/l` manual translation: text after the command, or — when the command is
/// a reply — the replied-to message.
async fn handle_l(state: &AppState, msg: &Message, args: &str) -> Result<String, String> {
    if !args.is_empty() {
        return Ok(handle_forced(state, msg.chat.id.0, args).await);
    }
    let Some(replied) = msg.reply_to_message() else {
        return Ok("Укажите текст после /l или ответьте командой /l на сообщение.".into());
    };
    let Some(text) = replied.text().or_else(|| replied.caption()) else {
        return Ok("↩️ Отвечайте на текстовое сообщение или фото с подписью.".into());
    };
    Ok(handle_forced(state, msg.chat.id.0, text).await)
}

/// Whether the command invoker may change chat settings.
async fn can_change_settings(bot: &ThrottledBot, msg: &Message) -> bool {
    match msg.from.as_ref() {
        Some(user) => crate::bot::settings::can_manage_settings(bot, &msg.chat, user).await,
        None => false,
    }
}

/// Handler of the manual `/l <text>` command: run the same hypothesis
/// ranking without the confidence gates, so words the automatic detection
/// was unsure about still get translated. Works even in chats where the
/// automatic corrections are switched off.
async fn handle_forced(state: &AppState, chat_id: i64, args: &str) -> String {
    if args.is_empty() {
        return "Укажите текст: /l nt,y".into();
    }
    let langs = match state.storage.chat_settings(chat_id).await {
        Ok(s) => s.langs,
        Err(e) => {
            warn!(error = %e, "chat_settings failed; using default languages");
            None
        }
    };
    match state.engine.analyze_forced(args, langs.as_deref()) {
        Some(correction) => {
            state
                .metrics
                .note_correction_pair(&format!("{}->{}", correction.active, correction.lang));
            render_reply(&state.cfg.reply_template, &correction.text)
        }
        None => "🤔 Не смог подобрать раскладку: текст уже выглядит осмысленным.".into(),
    }
}

pub async fn message(bot: ThrottledBot, state: AppState, msg: Message) -> ResponseResult<()> {
    state.metrics.messages_seen.fetch_add(1, Ordering::Relaxed);
    let Some(from) = msg.from.as_ref() else {
        return Ok(());
    };
    if from.is_bot {
        return Ok(());
    }
    let Some(text) = msg.text().or_else(|| msg.caption()) else {
        return Ok(());
    };

    // Plain-text alias for the settings menu (a word like "настройки" can
    // never be a layout slip, so it is safe to intercept here).
    if msg.text().is_some_and(|t| {
        let t = t.trim();
        t == "настройки" || t.eq_ignore_ascii_case("settings")
    }) {
        return crate::bot::settings::send_menu(bot, state, msg.chat.id, Some(msg.id)).await;
    }

    let settings = match state.storage.chat_settings(msg.chat.id.0).await {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "chat_settings failed; skipping message");
            return Ok(());
        }
    };
    if !settings.enabled {
        return Ok(());
    }

    state
        .metrics
        .messages_analyzed
        .fetch_add(1, Ordering::Relaxed);
    let Some(correction) = state.engine.analyze(text, settings.langs.as_deref()) else {
        return Ok(());
    };
    info!(
        chat = %msg.chat.id,
        pair = %format!("{}->{}", correction.active, correction.lang),
        "layout slip detected"
    );

    let reply = render_reply(&state.cfg.reply_template, &correction.text);

    // Replacement mode: delete the wrong-layout message and post the
    // translation instead. Requires the bot to have delete rights, so it
    // only applies to public (group) chats; everything else falls back to a
    // plain silent correction.
    let replace = settings.replace_messages && matches!(msg.chat.kind, ChatKind::Public(_));
    if replace {
        match bot.delete_message(msg.chat.id, msg.id).await {
            Ok(_) => {
                send_replacement(&bot, &msg, &reply).await;
                if let Some(user) = msg.from.as_ref() {
                    if !state
                        .storage
                        .is_replacement_muted(msg.chat.id.0, user.id.0)
                        .await
                    {
                        send_replacement_notification(&state, msg.chat.id, user.id.0).await;
                    }
                }
                state
                    .metrics
                    .corrections_sent
                    .fetch_add(1, Ordering::Relaxed);
                state
                    .metrics
                    .note_correction_pair(&format!("{}->{}", correction.active, correction.lang));
                if let Err(e) = state.storage.bump_corrections(msg.chat.id.0).await {
                    warn!(error = %e, "bump_corrections failed");
                }
                return Ok(());
            }
            Err(e) => {
                debug!(error = %e, "cannot delete message; falling back to a plain correction");
            }
        }
    }

    match bot
        .send_message(msg.chat.id, reply)
        .disable_notification(true)
        .link_preview_options(LinkPreviewOptions {
            is_disabled: true,
            url: None,
            prefer_large_media: false,
            prefer_small_media: false,
            show_above_text: false,
        })
        .await
    {
        Ok(_) => {
            state
                .metrics
                .corrections_sent
                .fetch_add(1, Ordering::Relaxed);
            state
                .metrics
                .note_correction_pair(&format!("{}->{}", correction.active, correction.lang));
            if let Err(e) = state.storage.bump_corrections(msg.chat.id.0).await {
                warn!(error = %e, "bump_corrections failed");
            }
        }
        Err(e) => {
            warn!(error = %e, "failed to send correction");
            state.metrics.send_errors.fetch_add(1, Ordering::Relaxed);
        }
    }
    Ok(())
}

/// The public replacement message: bold sender name linked to their account
/// (no @tag), followed by the translation.
async fn send_replacement(bot: &ThrottledBot, msg: &Message, translation: &str) {
    let text = match msg.from.as_ref() {
        Some(user) => {
            let name = escape_html(&full_name(user));
            format!(
                "<b><a href=\"tg://user?id={}\">{}</a>:</b> {}",
                user.id.0, name, translation
            )
        }
        None => translation.to_string(),
    };
    if let Err(e) = bot
        .send_message(msg.chat.id, text)
        .parse_mode(ParseMode::Html)
        .await
    {
        warn!(error = %e, "failed to send replacement message");
    }
}

/// The private (visible only to the author) notification about replacement
/// mode, with a "don't notify again" button. Sent as an ephemeral group
/// message via the raw Bot API 10.3 call (not yet typed in teloxide): the
/// regular `sendMessage` with `ephemeral_message_parameters`.
async fn send_replacement_notification(state: &AppState, chat_id: ChatId, user_id: u64) {
    let payload = serde_json::json!({
        "chat_id": chat_id.0,
        "text": "В этом чате включен режим перевода с заменой сообщений. \
                 Это значит, что ваше сообщение удалено, но переведено ботом. \
                 Администратор чата может отключить эту функцию в настройках.",
        "reply_markup": { "inline_keyboard": [[ {
            "text": "Не уведомлять снова",
            "callback_data": format!("mute:{chat_id}:{user_id}"),
        } ]]},
        "ephemeral_message_parameters": { "receiver_user_id": user_id },
    });
    let url = format!(
        "https://api.telegram.org/bot{}/sendMessage",
        state.cfg.bot_token
    );
    let result = state
        .raw_bot
        .client()
        .post(url)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&payload).unwrap_or_default())
        .send()
        .await;
    match result {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => warn!(status = %resp.status(), "replacement notification rejected"),
        Err(e) => warn!(error = %e, "failed to send replacement notification"),
    }
}

fn full_name(user: &User) -> String {
    match &user.last_name {
        Some(last) if !last.is_empty() => format!("{} {last}", user.first_name),
        _ => user.first_name.clone(),
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Callback for the "Не уведомлять снова" button on the replacement-mode
/// notification (ephemeral message): mutes the notification for this user
/// in this chat.
pub async fn mute_replacement_callback(
    bot: ThrottledBot,
    state: AppState,
    q: CallbackQuery,
) -> ResponseResult<()> {
    let Some(data) = q.data.as_deref() else {
        return Ok(());
    };
    let parts: Vec<&str> = data.split(':').collect();
    if parts.len() != 3 || parts[0] != "mute" {
        return Ok(());
    }
    let (Ok(chat_id), Ok(user_id)) = (parts[1].parse::<i64>(), parts[2].parse::<u64>()) else {
        return Ok(());
    };
    if let Err(e) = state.storage.mute_replacement(chat_id, user_id).await {
        warn!(error = %e, "mute_replacement failed");
    }
    bot.answer_callback_query(q.id.clone())
        .text("🔕 Больше не уведомлять")
        .await?;
    Ok(())
}

fn render_reply(template: &str, translation: &str) -> String {
    let text = template.replace("{translation}", translation);
    if text.chars().count() > MAX_REPLY_CHARS {
        let truncated: String = text.chars().take(MAX_REPLY_CHARS - 1).collect();
        format!("{truncated}…")
    } else {
        text
    }
}

fn help_text() -> String {
    "🔎 Я замечаю, когда текст набран в неверной раскладке клавиатуры, и отвечаю переводом.\n\n\
     Например: «z pfvtnbk» → «я заметил», «руддщ» → «hello».\n\n\
     Поддерживаемые языки: {langs}.\n\n\
     Команды:\n\
     /l текст — перевести вручную; можно ответить /l на сообщение\n\
     /settings — настройки чата (кнопки, только для админов)\n\
     /on — включить в этом чате\n\
     /off — выключить в этом чате\n\
     /status — статус чата\n\n\
     Ответы приходят обычным сообщением без уведомления. По умолчанию включена \
     замена: сообщение с неверной раскладкой удаляется, а бот публикует перевод.\
     \n\nВ группах мне нужно разрешение видеть все \
     сообщения (в @BotFather: /setprivacy → Disable) — или сделайте меня админом."
        .replace("{langs}", Lang::all_codes())
}
