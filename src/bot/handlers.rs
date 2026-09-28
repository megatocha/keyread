//! Update handlers: commands and message analysis.

use std::sync::atomic::Ordering;

use teloxide::prelude::*;
use teloxide::types::{ChatKind, LinkPreviewOptions, ParseMode, ReplyParameters, User};
use teloxide::utils::command::BotCommands;
use tracing::{info, warn};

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
        return crate::bot::settings::send_menu(bot, state, &msg.chat, Some(msg.id)).await;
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
        return crate::bot::settings::send_menu(bot, state, &msg.chat, Some(msg.id)).await;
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
    let pair = format!("{}->{}", correction.active, correction.lang);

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
                state.metrics.note_correction_pair(&pair);
                if let Err(e) = state.storage.bump_corrections(msg.chat.id.0, &pair).await {
                    warn!(error = %e, "bump_corrections failed");
                }
                return Ok(());
            }
            Err(e) => {
                // Most often the bot is not an admin with delete rights —
                // tell the author (visible only to them) and fall back to a
                // plain silent correction.
                warn!(error = %e, chat = %msg.chat.id, "cannot delete message for replacement");
                if let Some(user) = msg.from.as_ref() {
                    if !state
                        .storage
                        .is_replacement_muted(msg.chat.id.0, user.id.0)
                        .await
                    {
                        send_delete_failed_notice(&state, msg.chat.id, user.id.0).await;
                    }
                }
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
            state.metrics.note_correction_pair(&pair);
            if let Err(e) = state.storage.bump_corrections(msg.chat.id.0, &pair).await {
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
/// (no @tag), followed by the translation. If the original message was a
/// reply, the replacement replies to the same parent message.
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
    let mut request = bot
        .send_message(msg.chat.id, text)
        .parse_mode(ParseMode::Html);
    if let Some(replied) = msg.reply_to_message() {
        request = request.reply_parameters(ReplyParameters::new(replied.id));
    }
    if let Err(e) = request.await {
        warn!(error = %e, "failed to send replacement message");
    }
}

/// The private (visible only to the author) notification about replacement
/// mode, with a "don't notify again" button. Sent as an ephemeral group
/// message via the raw Bot API 10.3 call (not yet typed in teloxide): the
/// regular `sendMessage` with `ephemeral_message_parameters`.
async fn send_replacement_notification(state: &AppState, chat_id: ChatId, user_id: u64) {
    let text = "В этом чате включен режим перевода с заменой сообщений. \
                Это значит, что ваше сообщение удалено, но переведено ботом. \
                Администратор чата может отключить эту функцию в настройках.";
    send_ephemeral(state, chat_id, user_id, text).await;
}

/// Ephemeral warning shown only to the author when the message could not be
/// deleted (the bot is missing admin/delete rights).
async fn send_delete_failed_notice(state: &AppState, chat_id: ChatId, user_id: u64) {
    let text = "⚠️ Включен режим замены, но я не могу удалять сообщения: \
                сделайте меня администратором с правом удаления — \
                или отключите замену в /settings.";
    send_ephemeral(state, chat_id, user_id, text).await;
}

/// Send an ephemeral group message (visible only to `user_id`) with a
/// "don't notify again" mute button. Raw Bot API 10.3 call via the plain bot
/// client (not yet typed in teloxide).
///
/// The `ephemeral_message_id` assigned by Telegram is embedded into the
/// button (`mute:{chat}:{user}:{ephemeral_id}`) via
/// `editEphemeralMessageReplyMarkup`, so the mute callback can delete this
/// exact message with `deleteEphemeralMessage` (a regular `deleteMessage`
/// does NOT work for ephemeral messages: their `message_id` is 0).
async fn send_ephemeral(state: &AppState, chat_id: ChatId, user_id: u64, text: &str) {
    let payload = serde_json::json!({
        "chat_id": chat_id.0,
        "text": text,
        "reply_markup": { "inline_keyboard": [[ {
            "text": "Не уведомлять снова",
            "callback_data": format!("mute:{chat_id}:{user_id}"),
        } ]]},
        "ephemeral_message_parameters": { "receiver_user_id": user_id },
    });
    let base = format!("https://api.telegram.org/bot{}", state.cfg.bot_token);
    let sent = state
        .raw_bot
        .client()
        .post(format!("{base}/sendMessage"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&payload).unwrap_or_default())
        .send()
        .await;
    let resp = match sent {
        Ok(resp) => resp,
        Err(e) => {
            warn!(error = %e, "failed to send replacement notification");
            return;
        }
    };
    if !resp.status().is_success() {
        warn!(status = %resp.status(), "replacement notification rejected");
        return;
    }
    let body: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            warn!(error = %e, "failed to parse sendMessage response");
            return;
        }
    };
    let ephemeral_id = body
        .get("result")
        .and_then(|r| r.get("ephemeral_message_id"))
        .and_then(|v| v.as_i64());
    let Some(ephemeral_id) = ephemeral_id else {
        return;
    };
    // Patch the button so the callback carries the ephemeral id needed for
    // `deleteEphemeralMessage`.
    let edit_payload = serde_json::json!({
        "chat_id": chat_id.0,
        "receiver_user_id": user_id,
        "ephemeral_message_id": ephemeral_id,
        "reply_markup": { "inline_keyboard": [[ {
            "text": "Не уведомлять снова",
            "callback_data": format!("mute:{chat_id}:{user_id}:{ephemeral_id}"),
        } ]]},
    });
    match state
        .raw_bot
        .client()
        .post(format!("{base}/editEphemeralMessageReplyMarkup"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&edit_payload).unwrap_or_default())
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => warn!(
            status = %resp.status(),
            "editEphemeralMessageReplyMarkup rejected"
        ),
        Err(e) => warn!(error = %e, "failed to patch mute button"),
    }
}

/// Delete one ephemeral message via the raw Bot API (`deleteEphemeralMessage`).
/// Regular `deleteMessage` cannot remove ephemeral messages.
async fn delete_ephemeral(
    state: &AppState,
    chat_id: i64,
    receiver_user_id: u64,
    ephemeral_id: i64,
) {
    let payload = serde_json::json!({
        "chat_id": chat_id,
        "receiver_user_id": receiver_user_id,
        "ephemeral_message_id": ephemeral_id,
    });
    let url = format!(
        "https://api.telegram.org/bot{}/deleteEphemeralMessage",
        state.cfg.bot_token
    );
    match state
        .raw_bot
        .client()
        .post(url)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&payload).unwrap_or_default())
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => warn!(
            status = %resp.status(),
            chat_id,
            receiver_user_id,
            ephemeral_id,
            "deleteEphemeralMessage rejected"
        ),
        Err(e) => warn!(error = %e, "deleteEphemeralMessage failed"),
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
fn parse_mute_data(data: &str) -> Option<(i64, u64, Option<i64>)> {
    let parts: Vec<&str> = data.split(':').collect();
    if (parts.len() != 3 && parts.len() != 4) || parts[0] != "mute" {
        return None;
    }
    let chat_id = parts[1].parse::<i64>().ok()?;
    let user_id = parts[2].parse::<u64>().ok()?;
    let ephemeral_id = match parts.len() {
        3 => None,
        4 => Some(parts[3].parse::<i64>().ok()?),
        _ => return None,
    };
    Some((chat_id, user_id, ephemeral_id))
}

/// Callback for the "Не уведомлять снова" button on the replacement-mode
/// notification (ephemeral message): mutes the notification for this user
/// in this chat and deletes the notification message.
pub async fn mute_replacement_callback(
    bot: ThrottledBot,
    state: AppState,
    q: CallbackQuery,
) -> ResponseResult<()> {
    let Some(data) = q.data.as_deref() else {
        return Ok(());
    };
    let Some((chat_id, user_id, ephemeral_id)) = parse_mute_data(data) else {
        return Ok(());
    };
    if let Err(e) = state.storage.mute_replacement(chat_id, user_id).await {
        warn!(error = %e, "mute_replacement failed");
    }
    // Delete the ephemeral notification itself via `deleteEphemeralMessage`
    // (regular `deleteMessage` does not work for ephemeral messages).
    if let Some(ephemeral_id) = ephemeral_id {
        delete_ephemeral(&state, chat_id, user_id, ephemeral_id).await;
    } else if let Some(msg) = q.message.as_ref().and_then(|m| m.regular_message()) {
        // Backward compat: buttons sent before the ephemeral id was embedded
        // in callback_data. Best effort; expected to fail for ephemeral
        // messages (message_id 0), the mute above still applies.
        if let Err(e) = bot.delete_message(msg.chat.id, msg.id).await {
            warn!(error = %e, "failed to delete mute notification message");
        }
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
}
