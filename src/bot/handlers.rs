//! Update handlers: commands and message analysis.

use std::sync::atomic::Ordering;

use teloxide::prelude::*;
use teloxide::types::LinkPreviewOptions;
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
    let uid = msg.from.as_ref().map(|u| u.id.0).unwrap_or_default();
    if let Command::Settings = cmd {
        return crate::bot::settings::send_menu(bot, state, chat_id, Some(msg.id), uid).await;
    }
    let answer = match cmd {
        Command::Start | Command::Help => Ok(help_text()),
        Command::Settings => unreachable!("handled above"),
        Command::On => match state.storage.set_enabled(chat_id.0, true).await {
            Ok(()) => Ok("✅ Включено: буду подсказывать переводы раскладки в этом чате.".into()),
            Err(e) => {
                warn!(error = %e, "set_enabled failed");
                Err("⚠️ Не удалось сохранить настройку, попробуйте позже.".to_string())
            }
        },
        Command::Off => match state.storage.set_enabled(chat_id.0, false).await {
            Ok(()) => Ok("🔕 Выключено: больше не пишу в этом чате (/on — вернуть).".into()),
            Err(e) => {
                warn!(error = %e, "set_enabled failed");
                Err("⚠️ Не удалось сохранить настройку, попробуйте позже.".to_string())
            }
        },
        Command::Status => {
            let text = match state.storage.chat_settings(chat_id.0).await {
                Ok(s) => {
                    let langs = match &s.langs {
                        Some(l) => l.iter().map(|x| x.code()).collect::<Vec<_>>().join(", "),
                        None => "Все (по умолчанию)".into(),
                    };
                    format!(
                        "⚙️ Статус этого чата:\n— исправление: {}\n— целевые языки: {}\n— подсказок отправлено: {}\n\nИзменить настройки: /settings",
                        if s.enabled { "Включено" } else { "Выключено" },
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
        return crate::bot::settings::send_menu(bot, state, msg.chat.id, Some(msg.id), from.id.0)
            .await;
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
     /settings — настройки чата (кнопки)\n\
     /on — включить в этом чате\n\
     /off — выключить в этом чате\n\
     /status — статус чата\n\n\
     Ответы приходят обычным сообщением без уведомления. В группах мне нужно разрешение видеть все \
     сообщения (в @BotFather: /setprivacy → Disable) — или сделайте меня админом."
        .replace("{langs}", Lang::all_codes())
}
