//! Update handlers: commands and message analysis.

use std::sync::atomic::Ordering;

use frankenstein::methods::{
    AnswerCallbackQueryParams, DeleteMessageParams, EditEphemeralMessageReplyMarkupParams,
    SendMessageParams,
};
use frankenstein::types::{
    Chat, ChatType, EphemeralMessageParameters, InlineKeyboardButton, InlineKeyboardMarkup,
    LinkPreviewOptions, Message, ReplyMarkup, ReplyParameters, User,
};
use frankenstein::{AsyncTelegramApi, ParseMode};
use tracing::{info, warn};

use crate::layouts::Lang;
use crate::state::AppState;

use super::commands::{self, Command};

/// Max reply length with a safety margin for the template (Telegram limit
/// is 4096).
const MAX_REPLY_CHARS: usize = 4000;

pub async fn update(state: &AppState, msg: &Message) {
    // Slash commands first; everything else goes through the analysis flow
    // (its prefilter drops '/'-prefixed text anyway).
    if let Some(cmd) = commands::parse_command(
        &msg.text.clone().unwrap_or_default(),
        state.bot_username.as_deref(),
    ) {
        command(state, msg, cmd).await;
        return;
    }
    message(state, msg).await;
}

pub async fn command(state: &AppState, msg: &Message, cmd: Command) {
    state.metrics.commands.fetch_add(1, Ordering::Relaxed);
    let chat_id = msg.chat.id;
    if let Command::Settings = cmd {
        super::settings::send_menu(state, &msg.chat, Some(msg.message_id)).await;
        return;
    }
    let answer = match cmd {
        Command::Start | Command::Help => Ok(help_text()),
        Command::On | Command::Off => {
            // /on and /off change chat settings — administrators only.
            if !can_change_settings(state, msg).await {
                Ok("⚠️ Настройки может изменить только администратор.".into())
            } else {
                let on = matches!(cmd, Command::On);
                match state.storage.set_enabled(chat_id, on).await {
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
        Command::L(args) => {
            let text = match handle_l(state, msg, args.trim()).await {
                Ok(text) | Err(text) => text,
            };
            // In groups the /l answer is ephemeral — visible only to the
            // invoker, so manual lookups don't spam the chat.
            if is_group(&msg.chat) {
                if let Some(user) = msg.from.as_deref() {
                    if send_ephemeral(state, msg.chat.id, user.id, &text)
                        .await
                        .is_ok()
                    {
                        return;
                    }
                }
            }
            Ok(text)
        }
        Command::Settings => unreachable!("handled above"),
    };
    let text = match answer {
        Ok(text) | Err(text) => text,
    };
    let params = SendMessageParams::builder()
        .chat_id(chat_id)
        .text(text)
        .build();
    if let Err(e) = state.api.send_message(&params).await {
        warn!(error = %e, "failed to send command answer");
    }
}

/// `/l` manual translation: text after the command, or — when the command is
/// a reply — the replied-to message.
async fn handle_l(state: &AppState, msg: &Message, args: &str) -> Result<String, String> {
    if !args.is_empty() {
        return Ok(handle_forced(state, msg.chat.id, args).await);
    }
    let Some(replied) = msg.reply_to_message.as_deref() else {
        return Ok("Укажите текст после /l или ответьте командой /l на сообщение.".into());
    };
    let Some(text) = replied.text.clone().or_else(|| replied.caption.clone()) else {
        return Ok("↩️ Отвечайте на текстовое сообщение или фото с подписью.".into());
    };
    Ok(handle_forced(state, msg.chat.id, &text).await)
}

/// Whether the command invoker may change chat settings.
async fn can_change_settings(state: &AppState, msg: &Message) -> bool {
    match msg.from.as_deref() {
        Some(user) => super::settings::can_manage_settings(state, &msg.chat, user).await,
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

pub async fn message(state: &AppState, msg: &Message) {
    state.metrics.messages_seen.fetch_add(1, Ordering::Relaxed);
    let Some(from) = msg.from.as_deref() else {
        return;
    };
    if from.is_bot {
        return;
    }
    let Some(text) = msg.text.clone().or_else(|| msg.caption.clone()) else {
        return;
    };

    // Plain-text alias for the settings menu (a word like "настройки" can
    // never be a layout slip, so it is safe to intercept here).
    if msg.text.as_deref().is_some_and(|t| {
        let t = t.trim();
        t == "настройки" || t.eq_ignore_ascii_case("settings")
    }) {
        super::settings::send_menu(state, &msg.chat, Some(msg.message_id)).await;
        return;
    }

    let settings = match state.storage.chat_settings(msg.chat.id).await {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "chat_settings failed; skipping message");
            return;
        }
    };
    if !settings.enabled {
        return;
    }

    state
        .metrics
        .messages_analyzed
        .fetch_add(1, Ordering::Relaxed);
    let Some(correction) = state.engine.analyze(&text, settings.langs.as_deref()) else {
        return;
    };
    info!(
        chat = msg.chat.id,
        pair = %format!("{}->{}", correction.active, correction.lang),
        "layout slip detected"
    );

    let reply = render_reply(&state.cfg.reply_template, &correction.text);
    let pair = format!("{}->{}", correction.active, correction.lang);

    // Replacement mode: delete the wrong-layout message and post the
    // translation instead. Requires the bot to have delete rights, so it
    // only applies to group/supergroup chats (not private chats or
    // channels); everything else falls back to a plain silent correction.
    let replace = settings.replace_messages
        && matches!(
            msg.chat.type_field,
            frankenstein::types::ChatType::Group | frankenstein::types::ChatType::Supergroup
        );
    if replace {
        match state
            .api
            .delete_message(
                &DeleteMessageParams::builder()
                    .chat_id(msg.chat.id)
                    .message_id(msg.message_id)
                    .build(),
            )
            .await
        {
            Ok(_) => {
                send_replacement(state, msg, from, &reply).await;
                if !state
                    .storage
                    .is_replacement_muted(msg.chat.id, from.id)
                    .await
                {
                    send_replacement_notification(state, msg.chat.id, from.id).await;
                }
                record(state, msg.chat.id, &pair).await;
                return;
            }
            Err(e) => {
                // Most often the bot is not an admin with delete rights —
                // tell the author (visible only to them) and fall back to a
                // plain silent correction.
                warn!(error = %e, chat = msg.chat.id, "cannot delete message for replacement");
                if !state
                    .storage
                    .is_replacement_muted(msg.chat.id, from.id)
                    .await
                {
                    send_delete_failed_notice(state, msg.chat.id, from.id).await;
                }
            }
        }
    }

    send_correction(state, msg.chat.id, &reply).await;
    record(state, msg.chat.id, &pair).await;
}

fn is_group(chat: &Chat) -> bool {
    matches!(chat.type_field, ChatType::Group | ChatType::Supergroup)
}

/// Plain chat message (used for command answers).
async fn answer(state: &AppState, chat_id: i64, text: &str) {
    let params = SendMessageParams::builder()
        .chat_id(chat_id)
        .text(text.to_string())
        .build();
    if let Err(e) = state.api.send_message(&params).await {
        warn!(error = %e, "failed to send message");
    }
}

async fn record(state: &AppState, chat_id: i64, pair: &str) {
    state
        .metrics
        .corrections_sent
        .fetch_add(1, Ordering::Relaxed);
    state.metrics.note_correction_pair(pair);
    if let Err(e) = state.storage.bump_corrections(chat_id, pair).await {
        warn!(error = %e, "bump_corrections failed");
    }
}

/// Plain silent correction: no preview, no notification.
async fn send_correction(state: &AppState, chat_id: i64, reply: &str) {
    let params = SendMessageParams::builder()
        .chat_id(chat_id)
        .text(reply.to_string())
        .disable_notification(true)
        .link_preview_options(LinkPreviewOptions {
            is_disabled: Some(true),
            url: None,
            prefer_large_media: None,
            prefer_small_media: None,
            show_above_text: None,
        })
        .build();
    if let Err(e) = state.api.send_message(&params).await {
        warn!(error = %e, "failed to send correction");
        state.metrics.send_errors.fetch_add(1, Ordering::Relaxed);
    }
}

/// The public replacement message: bold sender name linked to their account
/// (no @tag), followed by the translation. If the original message was a
/// reply, the replacement replies to the same parent message.
async fn send_replacement(state: &AppState, msg: &Message, from: &User, translation: &str) {
    let name = escape_html(&full_name(from));
    let text = format!(
        "<b><a href=\"tg://user?id={}\">{}</a>:</b> {}",
        from.id,
        name,
        escape_html(translation),
    );
    let mut params = SendMessageParams::builder()
        .chat_id(msg.chat.id)
        .text(text)
        .parse_mode(ParseMode::Html)
        .link_preview_options(LinkPreviewOptions {
            is_disabled: Some(true),
            url: None,
            prefer_large_media: None,
            prefer_small_media: None,
            show_above_text: None,
        })
        .build();
    if let Some(replied) = msg.reply_to_message.as_deref() {
        params.reply_parameters = Some(ReplyParameters {
            message_id: Some(replied.message_id),
            chat_id: None,
            ephemeral_message_id: None,
            allow_sending_without_reply: Some(true),
            quote: None,
            quote_parse_mode: None,
            quote_entities: None,
            quote_position: None,
            checklist_task_id: None,
            poll_option_id: None,
        });
    }
    if let Err(e) = state.api.send_message(&params).await {
        warn!(error = %e, "failed to send replacement message");
    }
}

/// The private (visible only to the author) notification about replacement
/// mode, with a "don't notify again" button — an ephemeral group message
/// (Bot API 10.3). Returns the assigned ephemeral message id, if any, so the
/// mute callback can delete this exact message.
async fn send_replacement_notification(state: &AppState, chat_id: i64, user_id: u64) {
    let text = "В этом чате включен режим перевода с заменой сообщений. \
                Это значит, что ваше сообщение удалено, но переведено ботом. \
                Администратор чата может отключить эту функцию в настройках.";
    let ephemeral_id = send_ephemeral(state, chat_id, user_id, text).await;
    let Ok(ephemeral_id) = ephemeral_id else {
        return;
    };
    let Some(ephemeral_id) = ephemeral_id else {
        return;
    };
    // Patch the button so the callback carries the ephemeral id needed for
    // `deleteEphemeralMessage`.
    let button = InlineKeyboardButton::builder()
        .text("Не уведомлять снова")
        .callback_data(format!("mute:{chat_id}:{user_id}:{ephemeral_id}"))
        .build();
    let params = EditEphemeralMessageReplyMarkupParams::builder()
        .chat_id(chat_id)
        .receiver_user_id(user_id)
        .ephemeral_message_id(ephemeral_id)
        .reply_markup(InlineKeyboardMarkup {
            inline_keyboard: vec![vec![button]],
            force_reply: None,
        })
        .build();
    if let Err(e) = state.api.edit_ephemeral_message_reply_markup(&params).await {
        warn!(error = %e, "failed to patch mute button");
    }
}

/// Ephemeral warning shown only to the author when the message could not be
/// deleted (the bot is missing admin/delete rights).
async fn send_delete_failed_notice(state: &AppState, chat_id: i64, user_id: u64) {
    let text = "⚠️ Включен режим замены, но я не могу удалять сообщения: \
                сделайте меня администратором с правом удаления — \
                или отключите замену в /settings.";
    if let Err(e) = send_ephemeral(state, chat_id, user_id, text).await {
        warn!(error = %e, "failed to send ephemeral notice");
    }
}

/// Send an ephemeral group message (visible only to `user_id`) with a
/// "don't notify again" mute button. Returns the assigned ephemeral message
/// id, if Telegram reported one.
async fn send_ephemeral(
    state: &AppState,
    chat_id: i64,
    user_id: u64,
    text: &str,
) -> Result<Option<i32>, frankenstein::Error> {
    let button = InlineKeyboardButton::builder()
        .text("Не уведомлять снова")
        .callback_data(format!("mute:{chat_id}:{user_id}"))
        .build();
    let params = SendMessageParams::builder()
        .chat_id(chat_id)
        .text(text.to_string())
        .reply_markup(ReplyMarkup::InlineKeyboardMarkup(InlineKeyboardMarkup {
            inline_keyboard: vec![vec![button]],
            force_reply: None,
        }))
        .ephemeral_message_parameters(EphemeralMessageParameters {
            receiver_user_id: user_id,
            callback_query_id: None,
            replace_callback_query_message: None,
        })
        .build();
    match state.api.send_message(&params).await {
        Ok(resp) => Ok(resp.result.ephemeral_message_id),
        Err(e) => {
            warn!(error = %e, "failed to send ephemeral message");
            Err(e)
        }
    }
}

/// Delete one ephemeral message via the typed Bot API call (regular
/// `deleteMessage` cannot remove ephemeral messages).
async fn delete_ephemeral(state: &AppState, chat_id: i64, user_id: u64, ephemeral_id: i32) {
    let params = frankenstein::methods::DeleteEphemeralMessageParams {
        chat_id: frankenstein::types::ChatId::from(chat_id),
        receiver_user_id: user_id,
        ephemeral_message_id: ephemeral_id,
    };
    if let Err(e) = state.api.delete_ephemeral_message(&params).await {
        warn!(error = %e, "deleteEphemeralMessage failed");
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

/// Parse the mute button payload: `mute:{chat_id}:{user_id}[:{ephemeral_id}]`.
/// Returns `(chat_id, user_id, ephemeral_id)`.
fn parse_mute_data(data: &str) -> Option<(i64, u64, Option<i32>)> {
    let parts: Vec<&str> = data.split(':').collect();
    if (parts.len() != 3 && parts.len() != 4) || parts[0] != "mute" {
        return None;
    }
    let chat_id = parts[1].parse::<i64>().ok()?;
    let user_id = parts[2].parse::<u64>().ok()?;
    let ephemeral_id = match parts.len() {
        3 => None,
        4 => Some(parts[3].parse::<i32>().ok()?),
        _ => return None,
    };
    Some((chat_id, user_id, ephemeral_id))
}

/// Route callback queries: the mute button on replacement-mode notifications
/// vs. the settings menu.
pub async fn callback(state: &AppState, q: &frankenstein::types::CallbackQuery) {
    match q.data.as_deref() {
        Some(data) if data.starts_with("mute:") => {
            mute_replacement_callback(state, q).await;
        }
        _ => super::settings::settings_callback(state, q).await,
    }
}

/// Callback for the "Не уведомлять снова" button on the replacement-mode
/// notification (ephemeral message): mutes the notification for this user
/// in this chat and deletes the notification message.
pub async fn mute_replacement_callback(state: &AppState, q: &frankenstein::types::CallbackQuery) {
    let Some(data) = q.data.as_deref() else {
        return;
    };
    let Some((chat_id, user_id, ephemeral_id)) = parse_mute_data(data) else {
        return;
    };
    // The ephemeral notice is visible only to its receiver; ignore presses
    // from anyone else so one user cannot mute another.
    if q.from.id != user_id {
        warn!(user_id = q.from.id, "someone pressed a foreign mute button");
        return;
    }
    if let Err(e) = state.storage.mute_replacement(chat_id, user_id).await {
        warn!(error = %e, "mute_replacement failed");
    }
    // Delete the ephemeral notification itself via `deleteEphemeralMessage`
    // (regular `deleteMessage` does not work for ephemeral messages).
    if let Some(ephemeral_id) = ephemeral_id {
        delete_ephemeral(state, chat_id, user_id, ephemeral_id).await;
    }
    let params = AnswerCallbackQueryParams::builder()
        .callback_query_id(q.id.clone())
        .text("🔕 Больше не уведомлять")
        .build();
    if let Err(e) = state.api.answer_callback_query(&params).await {
        warn!(error = %e, "answer_callback_query failed");
    }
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
     /off — выключить в этом чате\n\n\
     Ответы приходят обычным сообщением без уведомления. По умолчанию включена \
     замена: сообщение с неверной раскладкой удаляется, а бот публикует перевод.\
     \n\nВ группах мне нужно разрешение видеть все \
     сообщения (в @BotFather: /setprivacy → Disable) — или сделайте меня админом."
        .replace("{langs}", Lang::all_codes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mute_data_accepts_old_and_new_format() {
        assert_eq!(parse_mute_data("mute:-1001:42"), Some((-1001, 42, None)));
        assert_eq!(
            parse_mute_data("mute:-1001:42:7"),
            Some((-1001, 42, Some(7)))
        );
    }

    #[test]
    fn parse_mute_data_rejects_garbage() {
        assert_eq!(parse_mute_data("mute:-1001"), None);
        assert_eq!(parse_mute_data("mute:-1001:42:7:9"), None);
        assert_eq!(parse_mute_data("s:close"), None);
        assert_eq!(parse_mute_data("mute:abc:42"), None);
        assert_eq!(parse_mute_data("mute:-1001:42:xyz"), None);
    }

    #[test]
    fn escape_html_escapes_specials() {
        assert_eq!(escape_html("a<b>&c"), "a&lt;b&gt;&amp;c");
        assert_eq!(escape_html("привет"), "привет");
    }
}
