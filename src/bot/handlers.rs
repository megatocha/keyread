//! Update handlers: commands and message analysis.

use std::sync::atomic::Ordering;

use frankenstein::methods::{
    AnswerCallbackQueryParams, CopyMessageParams, DeleteMessageParams,
    EditEphemeralMessageReplyMarkupParams, EditEphemeralMessageTextParams,
    EditMessageReplyMarkupParams, EditMessageTextParams, SendMessageParams,
};
use frankenstein::types::{
    Chat, ChatType, EphemeralMessageParameters, InlineKeyboardButton, InlineKeyboardMarkup,
    LinkPreviewOptions, Message, MessageEntity, MessageEntityType, ReplyMarkup, ReplyParameters,
    User,
};
use frankenstein::{AsyncTelegramApi, ParseMode};
use tracing::{info, warn};

use crate::i18n::{self, Texts, fill};
use crate::layouts::Lang;
use crate::state::AppState;
use crate::storage::{ChatSettings, UserSettings};

use super::commands::{self, Command};
use super::send_with_retry;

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
    let cmd_name = match &cmd {
        Command::Start => "start",
        Command::Help => "help",
        Command::Settings => "settings",
        Command::On => "on",
        Command::Off => "off",
        Command::L(_) => "l",
        Command::Logs => "logs",
    };
    state.metrics.note_command(cmd_name);
    let chat_id = msg.chat.id;
    if let Command::Settings = cmd {
        super::settings::send_menu(state, &msg.chat, Some(msg.message_id), msg.from.as_deref())
            .await;
        return;
    }
    let t = i18n::for_user(state, msg.from.as_deref()).await;
    if matches!(cmd, Command::Start | Command::Help) {
        // The short pitch with the "add to group" button only makes sense in
        // a private chat; a group that already has the bot gets the manual.
        let intro = matches!(cmd, Command::Start) && is_private(&msg.chat);
        send_intro(state, t, chat_id, intro).await;
        return;
    }
    let answer = match cmd {
        Command::Start | Command::Help => unreachable!("handled above"),
        Command::On | Command::Off => {
            // /on and /off change chat settings, administrators only.
            if !can_change_settings(state, msg).await {
                Ok(t.admins_only.into())
            } else {
                let on = matches!(cmd, Command::On);
                match state.storage.set_enabled(chat_id, on).await {
                    Ok(()) => Ok(if on { t.enabled_here } else { t.disabled_here }.into()),
                    Err(e) => {
                        warn!(error = %e, "set_enabled failed");
                        Err(t.save_failed.to_string())
                    }
                }
            }
        }
        Command::L(args) => {
            let text = match handle_l(state, t, msg, args.trim()).await {
                Ok(text) | Err(text) => text,
            };
            // In groups the /l answer is ephemeral, visible only to the
            // invoker, so manual lookups don't spam the chat. No keyboard:
            // the mute button belongs to replacement-mode notices only
            // (see send_ephemeral), not to translations.
            if is_group(&msg.chat)
                && let Some(user) = msg.from.as_deref()
                && post_ephemeral(state, msg.chat.id, user.id, &text, None, None)
                    .await
                    .is_ok()
            {
                return;
            }
            Ok(text)
        }
        Command::Settings => unreachable!("handled above"),
        Command::Logs => {
            // HTML log dumps need an HTML-parsing sender; plain denials go
            // through the shared plain-text sender below (ephemerally in
            // groups, so strangers' attempts stay invisible).
            match handle_logs(state, t, msg).await {
                LogsAnswer::Html { text, date, days } => {
                    if is_group(&msg.chat)
                        && let Some(user) = msg.from.as_deref()
                    {
                        // Ephemeral: post the text first, then attach the
                        // day-switch keyboard carrying the fresh ephemeral
                        // id (same pattern as the mute button). A failed
                        // post falls through to a plain send below.
                        if let Ok(ephemeral_id) = post_ephemeral(
                            state,
                            msg.chat.id,
                            user.id,
                            &text,
                            None,
                            Some(ParseMode::Html),
                        )
                        .await
                        {
                            if let (Some(user), Some(id)) = (msg.from.as_deref(), ephemeral_id)
                                && let Some(keyboard) =
                                    logs_keyboard(true, msg.chat.id, user.id, id, &days, &date)
                            {
                                let markup = EditEphemeralMessageReplyMarkupParams::builder()
                                    .chat_id(msg.chat.id)
                                    .receiver_user_id(user.id)
                                    .ephemeral_message_id(id)
                                    .reply_markup(keyboard)
                                    .build();
                                if let Err(e) = send_with_retry("ephemeral logs markup", || {
                                    state.api.edit_ephemeral_message_reply_markup(&markup)
                                })
                                .await
                                {
                                    warn!(error = %e, "failed to attach logs keyboard");
                                }
                            }
                            return;
                        }
                    }
                    // DM: plain send, then attach the day-switch keyboard to
                    // the posted message.
                    let params = SendMessageParams::builder()
                        .chat_id(chat_id)
                        .text(text)
                        .parse_mode(ParseMode::Html)
                        .build();
                    match send_with_retry("logs answer", || state.api.send_message(&params)).await {
                        Ok(resp) => {
                            if let Some(user) = msg.from.as_deref()
                                && let Some(keyboard) =
                                    logs_keyboard(false, msg.chat.id, user.id, 0, &days, &date)
                            {
                                let markup = EditMessageReplyMarkupParams::builder()
                                    .chat_id(msg.chat.id)
                                    .message_id(resp.result.message_id)
                                    .reply_markup(keyboard)
                                    .build();
                                if let Err(e) = send_with_retry("logs keyboard", || {
                                    state.api.edit_message_reply_markup(&markup)
                                })
                                .await
                                {
                                    warn!(error = %e, "failed to attach logs keyboard");
                                }
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, "failed to send logs answer");
                            state.metrics.note_send_error();
                        }
                    }
                    return;
                }
                LogsAnswer::Plain(text) => {
                    if is_group(&msg.chat)
                        && let Some(user) = msg.from.as_deref()
                        && post_ephemeral(state, msg.chat.id, user.id, &text, None, None)
                            .await
                            .is_ok()
                    {
                        return;
                    }
                    Ok(text)
                }
            }
        }
    };
    let text = match answer {
        Ok(text) | Err(text) => text,
    };
    let params = SendMessageParams::builder()
        .chat_id(chat_id)
        .text(text)
        .build();
    if let Err(e) = send_with_retry("command answer", || state.api.send_message(&params)).await {
        warn!(error = %e, "failed to send command answer");
        state.metrics.note_send_error();
    }
}

/// `/l` manual translation: text after the command, or (when the command is
/// a reply) the replied-to message.
async fn handle_l(
    state: &AppState,
    t: &Texts,
    msg: &Message,
    args: &str,
) -> Result<String, String> {
    let author = msg.from.as_deref().map(|u| (u.id, full_name(u)));
    if !args.is_empty() {
        return Ok(handle_forced(state, t, msg.chat.id, args, author).await);
    }
    let Some(replied) = msg.reply_to_message.as_deref() else {
        return Ok(t.l_usage.into());
    };
    let Some(text) = replied.text.clone().or_else(|| replied.caption.clone()) else {
        return Ok(t.l_no_text.into());
    };
    Ok(handle_forced(state, t, msg.chat.id, &text, author).await)
}

/// Whether the command invoker may change chat settings.
async fn can_change_settings(state: &AppState, msg: &Message) -> bool {
    match msg.from.as_deref() {
        Some(user) => super::settings::can_manage_settings(state, &msg.chat, user).await,
        None => false,
    }
}

/// Whether a log line belongs to a chat. Matches `chat=<id>` followed by a
/// non-digit, so chat `-1001` never matches `-10012`.
fn line_matches_chat(line: &str, chat_id: i64) -> bool {
    let tag = format!("chat={chat_id}");
    line.split(&tag)
        .skip(1)
        .any(|rest| rest.chars().next().is_none_or(|c| !c.is_ascii_digit()))
}

/// Last `max` lines of a log dump, optionally scoped to one chat.
fn tail_log_lines(text: &str, chat: Option<i64>, max: usize) -> Vec<&str> {
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| match chat {
            None => true,
            Some(id) => line_matches_chat(l, id),
        })
        .collect();
    kept.into_iter().rev().take(max).rev().collect()
}

/// Handler of `/logs`: tail of the rolling file log. Owner-only (`ADMIN_IDS`):
/// the command is hidden from the public menu, and anyone else gets a flat
/// denial instead of the log.
/// What `/logs` produced: an HTML log dump (with its day and the available
/// days for the switcher) or a plain-text status/denial. The sender must
/// HTML-parse only the former.
enum LogsAnswer {
    Html {
        text: String,
        date: String,
        days: Vec<String>,
    },
    Plain(String),
}

/// Lines per `/logs` answer.
const MAX_LOG_LINES: usize = 25;

/// `LOG_FILE` split into its directory and file-name prefix
/// (`/data/keyread.log` → (`/data`, `keyread.log`)).
fn log_location() -> Option<(std::path::PathBuf, String)> {
    let raw = std::env::var("LOG_FILE")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    let path = std::path::PathBuf::from(raw);
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())?
        .to_path_buf();
    let prefix = path.file_name()?.to_string_lossy().into_owned();
    Some((dir, prefix))
}

/// `YYYY-MM-DD` shape check (key/display purposes only, no calendar validation).
fn is_day_suffix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4]
            .iter()
            .chain(&b[5..7])
            .chain(&b[8..10])
            .all(|c| c.is_ascii_digit())
}

/// Available log days (`{prefix}.YYYY-MM-DD` files), oldest first. A bare
/// `{prefix}` file carries no date, so it is skipped.
fn log_day_files(dir: &std::path::Path, prefix: &str) -> Vec<(String, std::path::PathBuf)> {
    let mut days: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(dir)
        .ok()
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(prefix))
                .filter_map(|n| {
                    n.strip_prefix(prefix)
                        .and_then(|s| s.strip_prefix('.'))
                        .filter(|d| is_day_suffix(d))
                        .map(|d| (d.to_string(), dir.join(&n)))
                })
                .collect()
        })
        .unwrap_or_default();
    days.sort();
    days
}

/// `2026-10-07` → `7.10` for the day-switch buttons.
fn day_label(day: &str) -> String {
    if is_day_suffix(day)
        && let (Ok(m), Ok(d)) = (day[5..7].parse::<u8>(), day[8..10].parse::<u8>())
        && (1..=12).contains(&m)
        && (1..=31).contains(&d)
    {
        return format!("{d}.{m:02}");
    }
    day.to_string()
}

fn logs_callback_data(ephemeral: bool, chat_id: i64, user_id: u64, lid: i32, date: &str) -> String {
    if ephemeral {
        format!("logs:e:{chat_id}:{user_id}:{lid}:{date}")
    } else {
        format!("logs:d:{chat_id}:{user_id}:{date}")
    }
}

/// Day-switch row for `/logs`: previous/next day around the current one.
/// The current day needs no button, it is already shown in the header.
/// None when there is a single day.
fn logs_keyboard(
    ephemeral: bool,
    chat_id: i64,
    user_id: u64,
    lid: i32,
    days: &[String],
    current: &str,
) -> Option<InlineKeyboardMarkup> {
    if days.len() < 2 {
        return None;
    }
    let pos = days.iter().position(|d| d == current)?;
    let mut row = Vec::new();
    if let Some(prev) = pos.checked_sub(1).and_then(|i| days.get(i)) {
        row.push(nav_button(
            &format!("◄ {}", day_label(prev)),
            &logs_callback_data(ephemeral, chat_id, user_id, lid, prev),
        ));
    }
    if let Some(next) = days.get(pos + 1) {
        row.push(nav_button(
            &format!("{} ►", day_label(next)),
            &logs_callback_data(ephemeral, chat_id, user_id, lid, next),
        ));
    }
    if row.is_empty() {
        return None;
    }
    Some(InlineKeyboardMarkup {
        inline_keyboard: vec![row],
        force_reply: None,
    })
}

fn nav_button(label: &str, data: &str) -> InlineKeyboardButton {
    InlineKeyboardButton::builder()
        .text(label)
        .callback_data(data)
        .build()
}

/// Parsed `/logs` day-switch payload (`logs:{d|e}:{chat}:{user}:[{lid}:]{date}`).
struct LogsNav {
    ephemeral: bool,
    chat_id: i64,
    user_id: u64,
    lid: i32,
    date: String,
}

fn parse_logs_nav(data: &str) -> Option<LogsNav> {
    let parts: Vec<&str> = data.split(':').collect();
    if parts.first() != Some(&"logs") {
        return None;
    }
    let (ephemeral, rest) = match parts.get(1) {
        Some(&"d") => (false, &parts[2..]),
        Some(&"e") => (true, &parts[2..]),
        _ => return None,
    };
    let (chat, user, lid, date) = match (ephemeral, rest) {
        (false, [chat, user, date]) => (*chat, *user, 0, *date),
        (true, [chat, user, lid, date]) => (*chat, *user, lid.parse().ok()?, *date),
        _ => return None,
    };
    if !is_day_suffix(date) {
        return None;
    }
    Some(LogsNav {
        ephemeral,
        chat_id: chat.parse().ok()?,
        user_id: user.parse().ok()?,
        lid,
        date: date.to_string(),
    })
}

/// Silent acknowledgment of a callback query (dismisses the loading spinner),
/// with an optional alert toast.
async fn ack_query(state: &AppState, q: &frankenstein::types::CallbackQuery, toast: Option<&str>) {
    let base = AnswerCallbackQueryParams::builder().callback_query_id(q.id.clone());
    let params = match toast {
        Some(text) => base.text(text).show_alert(true).build(),
        None => base.build(),
    };
    if let Err(e) = state.api.answer_callback_query(&params).await {
        warn!(error = %e, "answer_callback_query failed");
    }
}

/// One rendered log day: HTML body, its date, and all available days for
/// the switcher.
struct LogsDay {
    html: String,
    date: String,
    days: Vec<String>,
}

/// Load and render one log day (`None` = latest). Chat scope filters lines
/// to one chat in groups; DMs pass `None`.
async fn load_logs_day(
    t: &'static Texts,
    scope: Option<i64>,
    day: Option<&str>,
) -> Result<LogsDay, &'static str> {
    let (dir, prefix) = log_location().ok_or(t.logs_off)?;
    let files = log_day_files(&dir, &prefix);
    if files.is_empty() {
        return Err(t.logs_missing);
    }
    let days: Vec<String> = files.iter().map(|(d, _)| d.clone()).collect();
    let (date, path) = match day {
        None => files.last().cloned().ok_or(t.logs_missing)?,
        Some(wanted) => files
            .into_iter()
            .find(|(d, _)| d == wanted)
            .ok_or(t.logs_no_day)?,
    };
    let content = tokio::fs::read_to_string(&path)
        .await
        .map_err(|_| t.logs_unreadable)?;
    let tail = tail_log_lines(&content, scope, MAX_LOG_LINES);
    if tail.is_empty() {
        return Err(t.logs_empty);
    }
    let label = format!("{prefix}.{date}");
    Ok(LogsDay {
        html: logs_html(&label, &tail),
        date,
        days,
    })
}

async fn handle_logs(state: &AppState, t: &'static Texts, msg: &Message) -> LogsAnswer {
    let Some(user) = msg.from.as_deref() else {
        return LogsAnswer::Plain(t.no_access.into());
    };
    if !state.cfg.admin_ids.contains(&user.id) {
        return LogsAnswer::Plain(t.no_access.into());
    }
    let scope = is_group(&msg.chat).then_some(msg.chat.id);
    match load_logs_day(t, scope, None).await {
        Ok(day) => LogsAnswer::Html {
            text: day.html,
            date: day.date,
            days: day.days,
        },
        Err(text) => LogsAnswer::Plain(text.into()),
    }
}

/// Render the `/logs` answer: file name plus tail lines inside a monospace
/// block, truncated to the reply budget. Content is HTML-escaped so the
/// `<pre>` wrapper always parses. Leading RFC3339 timestamps are shortened
/// to `HH:MM:SS`: the file already covers a single day (see its name).
fn logs_html(file_name: &str, tail: &[&str]) -> String {
    let lines: Vec<String> = tail.iter().map(|l| short_log_time(l)).collect();
    let mut body = format!("📄 {file_name}\n{}", lines.join("\n"));
    if body.chars().count() > MAX_REPLY_CHARS {
        let truncated: String = body.chars().take(MAX_REPLY_CHARS - 1).collect();
        body = format!("{truncated}…");
    }
    format!("<pre>{}</pre>", escape_html(&body))
}

/// Shorten a leading RFC3339 timestamp (`2026-10-05T21:12:38.735602Z`) to
/// just `HH:MM:SS`. Anything else passes through untouched.
fn short_log_time(line: &str) -> String {
    let mut parts = line.splitn(2, ' ');
    let (first, rest) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    match parse_rfc3339_hms(first) {
        Some(hms) if rest.is_empty() => hms,
        Some(hms) => format!("{hms} {rest}"),
        None => line.to_string(),
    }
}

/// Extract `HH:MM:SS` from `YYYY-MM-DDTHH:MM:SS[.frac][Z|±hh:mm]`.
/// Shape-checked only (digits and separators in the right places), this is
/// display-only, so no calendar validation.
fn parse_rfc3339_hms(s: &str) -> Option<String> {
    let (date, time) = s.split_once('T')?;
    let d = date.as_bytes();
    if d.len() != 10 || d[4] != b'-' || d[7] != b'-' {
        return None;
    }
    if !d[..4]
        .iter()
        .chain(&d[5..7])
        .chain(&d[8..10])
        .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if time.len() < 8 {
        return None;
    }
    let hms = &time[..8];
    let b = hms.as_bytes();
    if b[2] != b':' || b[5] != b':' {
        return None;
    }
    if !b[..2]
        .iter()
        .chain(&b[3..5])
        .chain(&b[6..8])
        .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let (hh, mm, ss): (u32, u32, u32) = (
        hms[..2].parse().ok()?,
        hms[3..5].parse().ok()?,
        hms[6..8].parse().ok()?,
    );
    if hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    Some(hms.to_string())
}

/// Handler of the manual `/l <text>` command: run the same hypothesis
/// ranking without the confidence gates, so words the automatic detection
/// was unsure about still get translated. Works even in chats where the
/// automatic corrections are switched off.
async fn handle_forced(
    state: &AppState,
    t: &Texts,
    chat_id: i64,
    args: &str,
    author: Option<(u64, String)>,
) -> String {
    if args.is_empty() {
        return t.l_usage.into();
    }
    // Manual lookups ignore both master switches (explicit request), but
    // still respect target and blocked languages.
    let author_id = author.as_ref().map(|(id, _)| *id);
    let user_fut = async {
        match author_id {
            Some(id) => state.storage.user_settings(id).await,
            None => Ok(UserSettings::default()),
        }
    };
    let (chat, user) = tokio::join!(state.storage.chat_settings(chat_id), user_fut);
    let chat = match chat {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "chat_settings failed; using defaults");
            ChatSettings::default()
        }
    };
    let user = match user {
        Ok(u) => u,
        Err(e) => {
            warn!(error = %e, "user_settings failed; using defaults");
            UserSettings::default()
        }
    };
    let targets = effective_targets(&chat, &user, &state.cfg.enabled_langs);
    match state.engine.analyze_forced(args, Some(&targets)) {
        Some(correction) if !is_source_blocked(&chat, &user, correction.active) => {
            let pair = format!("{}->{}", correction.active, correction.lang);
            record(state, chat_id, &pair, author).await;
            render_reply(&state.cfg.reply_template, &correction.text)
        }
        _ => t.layout_ok.into(),
    }
}

/// Private-chat handling: every user message is a translation request, so it
/// runs the forced (`/l`-equivalent) ranking without confidence gates or
/// master switches. Target and blocked languages still apply, exactly like
/// `/l`. Stats are recorded by `handle_forced` on success.
async fn direct_message(state: &AppState, msg: &Message, from: &User, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    state
        .metrics
        .messages_analyzed
        .fetch_add(1, Ordering::Relaxed);
    let t = i18n::for_user(state, Some(from)).await;
    let reply = handle_forced(
        state,
        t,
        msg.chat.id,
        text,
        Some((from.id, full_name(from))),
    )
    .await;
    send_correction(state, msg.chat.id, &reply).await;
}

pub async fn message(state: &AppState, msg: &Message) {
    state.metrics.messages_seen.fetch_add(1, Ordering::Relaxed);
    // Service message about newcomers: greet each of them ephemerally.
    // Runs before every early return below: join notices carry no text.
    if let Some(joiners) = msg.new_chat_members.as_deref() {
        welcome_joiners(state, msg.chat.id, is_group(&msg.chat), joiners).await;
    }
    let Some(from) = msg.from.as_deref() else {
        return;
    };
    if from.is_bot {
        return;
    }
    let Some(text) = msg.text.clone().or_else(|| msg.caption.clone()) else {
        return;
    };

    // Plain-text alias for the settings menu, in any of the bot's languages
    // (a word like "настройки" can never be a layout slip, so it is safe to
    // intercept here).
    if msg.text.as_deref().is_some_and(i18n::is_settings_word) {
        super::settings::send_menu(state, &msg.chat, Some(msg.message_id), Some(from)).await;
        return;
    }

    // Private chat: no crowd to filter, any message from the user is a
    // translation request, so it goes through the forced (/l-equivalent)
    // path instead of the confidence-gated group detection below.
    if is_private(&msg.chat) {
        direct_message(state, msg, from, &text).await;
        return;
    }

    // The two settings rows are independent: load them concurrently.
    // Personal layer: the author's DM settings follow them into every
    // chat. The personal switch can only opt out on top of the chat
    // switch, never force corrections into a chat that disabled them.
    let (settings, user) = tokio::join!(
        state.storage.chat_settings(msg.chat.id),
        state.storage.user_settings(from.id)
    );
    let settings = match settings {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "chat_settings failed; skipping message");
            return;
        }
    };
    let user = match user {
        Ok(u) => u,
        Err(e) => {
            warn!(error = %e, "user_settings failed; using defaults");
            UserSettings::default()
        }
    };
    if !corrections_allowed(settings.enabled, user.enabled) {
        return;
    }

    // Code blocks and links are never layout slips in themselves: a message
    // made only of them carries nothing to correct, so skip it instead of
    // risking a false fire on code identifiers or URLs.
    let entities = if msg.text.is_none() {
        msg.caption_entities.as_deref()
    } else {
        msg.entities.as_deref()
    };
    if mask_noisy_spans(&text, entities).trim().is_empty() {
        return;
    }

    state
        .metrics
        .messages_analyzed
        .fetch_add(1, Ordering::Relaxed);
    let targets = effective_targets(&settings, &user, &state.cfg.enabled_langs);
    let Some(correction) = state.engine.analyze(&text, Some(&targets)) else {
        return;
    };
    // Blocked source layout: text typed in an excluded language is never a
    // typo, no matter how confident the ranking is.
    if is_source_blocked(&settings, &user, correction.active) {
        return;
    }
    info!(
        chat = msg.chat.id,
        user = from.id,
        pair = %format!("{}->{}", correction.active, correction.lang),
        original = %snippet(&text, 200),
        translation = %snippet(&correction.text, 200),
        "layout slip detected"
    );

    let reply = render_reply(&state.cfg.reply_template, &correction.text);
    let pair = format!("{}->{}", correction.active, correction.lang);

    // Replacement mode: delete the wrong-layout message and post the
    // translation instead. Requires the bot to have delete rights, so it
    // only applies to group/supergroup chats (not private chats or
    // channels); everything else falls back to a plain silent correction.
    // Messages with code or links are never replaced (only replied to):
    // deletion would destroy content the translation cannot carry over.
    let replace = settings.replace_messages
        && matches!(
            msg.chat.type_field,
            frankenstein::types::ChatType::Group | frankenstein::types::ChatType::Supergroup
        )
        && !has_noisy_spans(entities);
    if replace {
        // Media messages carry their content outside `text`: copy the file
        // with a translated caption instead of posting text only.
        let replaced = if has_media(msg) {
            replace_media(state, msg, from, &correction.text).await
        } else {
            replace_text(state, msg, from, &reply).await
        };
        if replaced {
            record(state, msg.chat.id, &pair, Some((from.id, full_name(from)))).await;
            return;
        }
    }

    send_correction(state, msg.chat.id, &reply).await;
    record(state, msg.chat.id, &pair, Some((from.id, full_name(from)))).await;
}

fn is_group(chat: &Chat) -> bool {
    matches!(chat.type_field, ChatType::Group | ChatType::Supergroup)
}

fn is_private(chat: &Chat) -> bool {
    matches!(chat.type_field, ChatType::Private)
}

/// Whether automatic corrections may fire for one author's message: the
/// chat master switch AND the author's personal switch. In other words,
/// personal OFF disables corrections for that author in every chat, and
/// chat OFF disables them for everyone in that chat.
fn corrections_allowed(chat_enabled: bool, user_enabled: bool) -> bool {
    chat_enabled && user_enabled
}

/// Effective correction targets for one author's message. Priority: the
/// chat's explicit selection wins; otherwise the author's personal
/// selection (synced from their DM); otherwise the operator default.
/// The blocklist does NOT filter here: it constrains the detected source
/// layout instead (see `is_source_blocked`).
fn effective_targets(chat: &ChatSettings, user: &UserSettings, defaults: &[Lang]) -> Vec<Lang> {
    chat.langs
        .as_deref()
        .or(user.langs.as_deref())
        .unwrap_or(defaults)
        .to_vec()
}

/// Whether the layout the text was typed in is excluded: either blocklist
/// (chat or personal) vetoes corrections *from* that language. Unlike the
/// target selection, this is a union: one side is enough to leave the text
/// alone.
fn is_source_blocked(chat: &ChatSettings, user: &UserSettings, active: Lang) -> bool {
    chat.blocked.contains(&active) || user.blocked.contains(&active)
}

async fn record(state: &AppState, chat_id: i64, pair: &str, author: Option<(u64, String)>) {
    state
        .metrics
        .corrections_sent
        .fetch_add(1, Ordering::Relaxed);
    state.metrics.note_correction_pair(pair);
    if let Err(e) = state.storage.bump_corrections(chat_id, pair).await {
        warn!(error = %e, "bump_corrections failed");
    }
    if let Some((user_id, name)) = author
        && let Err(e) = state.storage.bump_user(chat_id, user_id, &name).await
    {
        warn!(error = %e, "bump_user failed");
    }
}

/// Short preview for logs: first `max` chars plus an ellipsis.
fn snippet(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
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
    if let Err(e) = send_with_retry("correction", || state.api.send_message(&params)).await {
        warn!(error = %e, "failed to send correction");
        state.metrics.note_send_error();
    }
}

/// The public replacement message: bold sender name linked to their account
/// (no @tag), followed by the translation. If the original message was a
/// reply, the replacement replies to the same parent message; in forum
/// topics it stays in the same thread.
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
        .maybe_message_thread_id(msg.message_thread_id)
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
    if let Some(reply_parameters) = reply_to_parent(msg) {
        params.reply_parameters = Some(reply_parameters);
    }
    if let Err(e) = send_with_retry("replacement", || state.api.send_message(&params)).await {
        warn!(error = %e, "failed to send replacement message");
        state.metrics.note_send_error();
    }
}

/// Parent reply linkage shared by both replacement paths: if the original
/// message was a reply, the replacement answers the same parent.
fn reply_to_parent(msg: &Message) -> Option<ReplyParameters> {
    msg.reply_to_message
        .as_deref()
        .map(|replied| ReplyParameters {
            message_id: Some(replied.message_id),
            chat_id: None,
            ephemeral_message_id: None,
            allow_sending_without_reply: Some(true),
            quote: None,
            quote_parse_mode: None,
            quote_entities: None,
            quote_rich_texts: None,
            quote_position: None,
            checklist_task_id: None,
            poll_option_id: None,
        })
}

/// Whether the message carries its content outside `text`, i.e. the plain
/// text replacement would destroy it: captioned media of any kind.
fn has_media(msg: &Message) -> bool {
    msg.photo.is_some()
        || msg.video.is_some()
        || msg.document.is_some()
        || msg.animation.is_some()
        || msg.audio.is_some()
        || msg.voice.is_some()
}

/// Whether the message carries code or links: such content must never be
/// deleted by replacement, since the translation cannot carry it over.
fn has_noisy_spans(entities: Option<&[MessageEntity]>) -> bool {
    entities.is_some_and(|es| {
        es.iter().any(|e| {
            matches!(
                e.type_field,
                MessageEntityType::Pre
                    | MessageEntityType::Code
                    | MessageEntityType::Url
                    | MessageEntityType::TextLink
            )
        })
    })
}

/// Replace code/link spans with spaces. Telegram entity offsets are in
/// UTF-16 code units, so chars outside the Basic Multilingual Plane (emoji)
/// count double, so naive char counting would shift every span after them.
fn mask_noisy_spans(text: &str, entities: Option<&[MessageEntity]>) -> String {
    // UTF-16 offset of each char boundary.
    let mut bounds: Vec<u32> = Vec::with_capacity(text.len() + 1);
    let mut acc: u32 = 0;
    bounds.push(0);
    for ch in text.chars() {
        acc += ch.len_utf16() as u32;
        bounds.push(acc);
    }
    let mut skip = vec![false; text.chars().count()];
    for e in entities.unwrap_or_default() {
        if !matches!(
            e.type_field,
            MessageEntityType::Pre
                | MessageEntityType::Code
                | MessageEntityType::Url
                | MessageEntityType::TextLink
        ) {
            continue;
        }
        let (start, end) = (
            u32::from(e.offset),
            u32::from(e.offset) + u32::from(e.length),
        );
        if end > acc {
            continue; // malformed entity, ignore it
        }
        for (i, w) in bounds.windows(2).enumerate() {
            if w[0] < end && w[1] > start {
                skip[i] = true;
            }
        }
    }
    text.chars()
        .enumerate()
        .map(|(i, ch)| if skip[i] { ' ' } else { ch })
        .collect()
}

/// Caption-safe replacement line: the same "Name: translation" shape as the
/// text replacement, truncated to the 1024-char caption limit (with margin).
const MAX_CAPTION_CHARS: usize = 1000;

fn render_caption_reply(user_id: u64, name: &str, translation: &str) -> String {
    let budget = MAX_CAPTION_CHARS.saturating_sub(name.chars().count() + 2);
    let short: String = if translation.chars().count() > budget {
        let mut t: String = translation.chars().take(budget.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        translation.to_string()
    };
    format!(
        "<b><a href=\"tg://user?id={user_id}\">{}</a>:</b> {}",
        escape_html(name),
        escape_html(&short),
    )
}

/// Delete one message; the caller decides what a failure means.
async fn delete_one(
    state: &AppState,
    chat_id: i64,
    message_id: i32,
) -> Result<(), frankenstein::Error> {
    let params = DeleteMessageParams::builder()
        .chat_id(chat_id)
        .message_id(message_id)
        .build();
    send_with_retry("delete message", || state.api.delete_message(&params))
        .await
        .map(|_| ())
}

/// Tell the author about replacement mode, unless they muted it.
async fn notify_replacement_unless_muted(state: &AppState, chat_id: i64, author: &User) {
    if !state.storage.is_replacement_muted(chat_id, author.id).await {
        send_replacement_notification(state, chat_id, author).await;
    }
}

/// Tell the author the bot lacks delete rights, unless they muted notices.
/// Most often the bot is not an admin with delete rights.
async fn notify_delete_failed_unless_muted(state: &AppState, chat_id: i64, author: &User) {
    if !state.storage.is_replacement_muted(chat_id, author.id).await {
        send_delete_failed_notice(state, chat_id, author).await;
    }
}

/// Text replacement: delete the original, post "Name: translation".
/// Returns true when the replacement landed and the flow ends here.
async fn replace_text(state: &AppState, msg: &Message, from: &User, reply: &str) -> bool {
    match delete_one(state, msg.chat.id, msg.message_id).await {
        Ok(()) => {
            send_replacement(state, msg, from, reply).await;
            notify_replacement_unless_muted(state, msg.chat.id, from).await;
            true
        }
        Err(e) => {
            warn!(error = %e, chat = msg.chat.id, "cannot delete message for replacement");
            notify_delete_failed_unless_muted(state, msg.chat.id, from).await;
            false
        }
    }
}

/// Copy a media message with the translated caption, then delete the
/// original. The copy must go first: `copyMessage` needs the source to
/// still exist. If the delete fails afterwards, the copy is rolled back so
/// the chat never ends up with both, and the caller falls back to a plain
/// correction. Returns true when the replacement landed.
async fn replace_media(state: &AppState, msg: &Message, from: &User, translation: &str) -> bool {
    let copy_id = match copy_with_translation(state, msg, from, translation).await {
        Ok(id) => id,
        Err(e) => {
            warn!(error = %e, chat = msg.chat.id, "cannot copy media for replacement");
            state.metrics.note_send_error();
            return false;
        }
    };
    match delete_one(state, msg.chat.id, msg.message_id).await {
        Ok(()) => {
            notify_replacement_unless_muted(state, msg.chat.id, from).await;
            true
        }
        Err(e) => {
            warn!(error = %e, chat = msg.chat.id, "copied media but cannot delete original; rolling back");
            if let Err(e) = delete_one(state, msg.chat.id, copy_id).await {
                warn!(error = %e, chat = msg.chat.id, "rollback copy delete failed");
            }
            notify_delete_failed_unless_muted(state, msg.chat.id, from).await;
            false
        }
    }
}

/// Re-send any media message (photo, video, document, …) with the
/// translation as its caption, preserving reply linkage and forum thread.
/// Returns the new message id.
async fn copy_with_translation(
    state: &AppState,
    msg: &Message,
    from: &User,
    translation: &str,
) -> Result<i32, frankenstein::Error> {
    let caption = render_caption_reply(from.id, &full_name(from), translation);
    let mut params = CopyMessageParams::builder()
        .chat_id(msg.chat.id)
        .maybe_message_thread_id(msg.message_thread_id)
        .from_chat_id(msg.chat.id)
        .message_id(msg.message_id)
        .caption(caption)
        .parse_mode(ParseMode::Html)
        .build();
    if let Some(reply_parameters) = reply_to_parent(msg) {
        params.reply_parameters = Some(reply_parameters);
    }
    send_with_retry("copy media", || state.api.copy_message(&params))
        .await
        .map(|resp| resp.result.message_id)
}

/// The private (visible only to the author) notification about replacement
/// mode, with a "don't notify again" button: an ephemeral group message
/// (Bot API 10.3).
async fn send_replacement_notification(state: &AppState, chat_id: i64, author: &User) {
    let t = i18n::for_user(state, Some(author)).await;
    if let Err(e) = send_ephemeral(state, t, chat_id, author.id, t.replaced).await {
        warn!(error = %e, "failed to send replacement notification");
    }
}

/// Ephemeral warning shown only to the author when the message could not be
/// deleted (the bot is missing admin/delete rights).
async fn send_delete_failed_notice(state: &AppState, chat_id: i64, author: &User) {
    let t = i18n::for_user(state, Some(author)).await;
    if let Err(e) = send_ephemeral(state, t, chat_id, author.id, t.cant_delete).await {
        warn!(error = %e, "failed to send ephemeral notice");
    }
}

/// Send a replacement-mode notice: an ephemeral group message (visible only
/// to `user_id`) with a "don't notify again" mute button. For other
/// ephemeral answers (like `/l` translations) use `post_ephemeral` directly,
/// they must not carry the mute button. Returns the assigned ephemeral
/// message id, if Telegram reported one.
///
/// The button is first sent with a placeholder payload, then patched to
/// carry the ephemeral id needed for `deleteEphemeralMessage`, so every
/// caller (replacement notices and delete-failed warnings alike) gets a
/// deletable button. If the patch fails the button still mutes (the old
/// 3-part payload is accepted); the mute callback additionally falls back
/// to the query's own message id (see `query_ephemeral_id`).
async fn send_ephemeral(
    state: &AppState,
    t: &Texts,
    chat_id: i64,
    user_id: u64,
    text: &str,
) -> Result<Option<i32>, frankenstein::Error> {
    let button = InlineKeyboardButton::builder()
        .text(t.mute)
        .callback_data(format!("mute:{chat_id}:{user_id}"))
        .build();
    let ephemeral_id = post_ephemeral(
        state,
        chat_id,
        user_id,
        text,
        Some(ReplyMarkup::InlineKeyboardMarkup(InlineKeyboardMarkup {
            inline_keyboard: vec![vec![button]],
            force_reply: None,
        })),
        None,
    )
    .await?;
    let Some(ephemeral_id) = ephemeral_id else {
        return Ok(None);
    };
    // Patch the button so the callback carries the ephemeral id needed for
    // `deleteEphemeralMessage`.
    let button = InlineKeyboardButton::builder()
        .text(t.mute)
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
    if let Err(e) = send_with_retry("ephemeral markup", || {
        state.api.edit_ephemeral_message_reply_markup(&params)
    })
    .await
    {
        warn!(error = %e, "failed to patch mute button");
    }
    Ok(Some(ephemeral_id))
}

/// Post an ephemeral group message (visible only to `user_id`), with an
/// optional keyboard and an optional parse mode (HTML for `/logs`, plain
/// for the mute notices and greetings). The mute button and friends go
/// through here; the newcomer greeting passes no keyboard at all.
async fn post_ephemeral(
    state: &AppState,
    chat_id: i64,
    user_id: u64,
    text: &str,
    reply_markup: Option<ReplyMarkup>,
    parse_mode: Option<ParseMode>,
) -> Result<Option<i32>, frankenstein::Error> {
    let mut params = SendMessageParams::builder()
        .chat_id(chat_id)
        .text(text.to_string())
        .ephemeral_message_parameters(EphemeralMessageParameters {
            receiver_user_id: Some(user_id),
            callback_query_id: None,
            replace_callback_query_message: None,
        })
        .build();
    if let Some(reply_markup) = reply_markup {
        params.reply_markup = Some(reply_markup);
    }
    params.parse_mode = parse_mode;
    match send_with_retry("ephemeral message", || state.api.send_message(&params)).await {
        Ok(resp) => Ok(resp.result.ephemeral_message_id),
        Err(e) => {
            warn!(error = %e, "failed to send ephemeral message");
            state.metrics.note_send_error();
            Err(e)
        }
    }
}

/// One-time hello for newcomers, visible only to each of them (Bot API
/// 10.3 ephemeral messages): what the bot does here, without a sound to
/// the rest of the chat.
fn welcome_text(t: &Texts, replace: bool) -> String {
    if replace {
        format!("{} {}", t.welcome, t.welcome_replace)
    } else {
        t.welcome.to_string()
    }
}

async fn welcome_joiners(state: &AppState, chat_id: i64, is_group: bool, joiners: &[User]) {
    let humans: Vec<&User> = joiners.iter().filter(|u| !u.is_bot).collect();
    if humans.is_empty() {
        return;
    }
    let settings = match state.storage.chat_settings(chat_id).await {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "chat_settings failed; skipping welcome");
            return;
        }
    };
    if !settings.enabled {
        return;
    }
    for user in humans {
        let t = i18n::for_user(state, Some(user)).await;
        let text = welcome_text(t, settings.replace_messages && is_group);
        if let Err(e) = post_ephemeral(state, chat_id, user.id, &text, None, None).await {
            warn!(error = %e, chat = chat_id, user = user.id, "failed to send welcome");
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
    if let Err(e) = send_with_retry("delete ephemeral", || {
        state.api.delete_ephemeral_message(&params)
    })
    .await
    {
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

/// Route callback queries: the mute button, the `/logs` day switcher,
/// vs. the settings menu.
pub async fn callback(state: &AppState, q: &frankenstein::types::CallbackQuery) {
    match q.data.as_deref() {
        Some(data) if data.starts_with("mute:") => {
            mute_replacement_callback(state, q).await;
        }
        Some(data) if data.starts_with("logs:") => {
            logs_callback(state, q).await;
        }
        _ => super::settings::settings_callback(state, q).await,
    }
}

/// Re-rendering identical content is a normal outcome, not an error:
/// Telegram answers edits-to-same with HTTP 400, e.g. on a double tap while
/// the first edit is still in flight.
fn is_not_modified(e: &frankenstein::Error) -> bool {
    e.to_string().contains("message is not modified")
}

/// Day switch on a `/logs` answer: re-render the chosen day in place.
/// `editMessageText` in DMs (message id comes from the query itself),
/// `editEphemeralMessageText` in groups (ephemeral id rides in the payload,
/// since the query may not carry the message).
async fn logs_callback(state: &AppState, q: &frankenstein::types::CallbackQuery) {
    let Some(nav) = q.data.as_deref().and_then(parse_logs_nav) else {
        ack_query(state, q, None).await;
        return;
    };
    // Buttons belong to the invoker, and the log is owner-only anyway.
    if q.from.id != nav.user_id || !state.cfg.admin_ids.contains(&q.from.id) {
        warn!(user_id = q.from.id, "foreign logs button press");
        ack_query(state, q, None).await;
        return;
    }
    let t = i18n::for_user(state, Some(&q.from)).await;
    let day = match load_logs_day(t, nav.ephemeral.then_some(nav.chat_id), Some(&nav.date)).await {
        Ok(day) => day,
        Err(toast) => {
            ack_query(state, q, Some(toast)).await;
            return;
        }
    };
    let keyboard = logs_keyboard(
        nav.ephemeral,
        nav.chat_id,
        nav.user_id,
        nav.lid,
        &day.days,
        &day.date,
    );
    if nav.ephemeral {
        let params = EditEphemeralMessageTextParams::builder()
            .chat_id(nav.chat_id)
            .receiver_user_id(nav.user_id)
            .ephemeral_message_id(nav.lid)
            .text(day.html)
            .parse_mode(ParseMode::Html)
            .maybe_reply_markup(keyboard)
            .build();
        if let Err(e) = send_with_retry("edit ephemeral logs", || {
            state.api.edit_ephemeral_message_text(&params)
        })
        .await
            && !is_not_modified(&e)
        {
            warn!(error = %e, "failed to switch logs day");
            ack_query(state, q, Some(t.refresh_failed)).await;
            return;
        }
    } else {
        let Some((chat_id, message_id)) = query_message_target(q) else {
            ack_query(state, q, None).await;
            return;
        };
        let params = EditMessageTextParams::builder()
            .chat_id(chat_id)
            .message_id(message_id)
            .text(day.html)
            .parse_mode(ParseMode::Html)
            .maybe_reply_markup(keyboard)
            .build();
        if let Err(e) = send_with_retry("edit logs", || state.api.edit_message_text(&params)).await
            && !is_not_modified(&e)
        {
            warn!(error = %e, "failed to switch logs day");
            ack_query(state, q, Some(t.refresh_failed)).await;
            return;
        }
    }
    ack_query(state, q, None).await;
}

/// (chat, message) the query was attached to, if it was a regular message.
fn query_message_target(q: &frankenstein::types::CallbackQuery) -> Option<(i64, i32)> {
    match q.message.as_ref()? {
        frankenstein::types::MaybeInaccessibleMessage::Message(m) => {
            Some((m.chat.id, m.message_id))
        }
        _ => None,
    }
}

/// Ephemeral id carried by the callback query's own message, if Telegram
/// attached it. Ephemeral button presses don't reliably carry `message`,
/// so the id is primarily embedded in the payload (see `send_ephemeral`);
/// this is the fallback for old 3-part buttons, for notices whose patch
/// never landed (offline client, failed edit), and for any future path
/// that skips the patch.
fn query_ephemeral_id(q: &frankenstein::types::CallbackQuery) -> Option<i32> {
    match q.message.as_ref()? {
        frankenstein::types::MaybeInaccessibleMessage::Message(m) => m.ephemeral_message_id,
        _ => None,
    }
}

/// Callback for the "don't notify again" button on the replacement-mode
/// notification (ephemeral message): mutes the notification for this user
/// in this chat and deletes the notification message.
pub async fn mute_replacement_callback(state: &AppState, q: &frankenstein::types::CallbackQuery) {
    let Some(data) = q.data.as_deref() else {
        // Never leave the spinner hanging: a press without payload is still
        // a press the client waits on.
        ack_query(state, q, None).await;
        return;
    };
    let Some((chat_id, user_id, ephemeral_id)) = parse_mute_data(data) else {
        ack_query(state, q, None).await;
        return;
    };
    state.metrics.note_callback("mute");
    let t = i18n::for_user(state, Some(&q.from)).await;
    // The ephemeral notice is visible only to its receiver; ignore presses
    // from anyone else so one user cannot mute another.
    if q.from.id != user_id {
        warn!(user_id = q.from.id, "someone pressed a foreign mute button");
        ack_query(state, q, None).await;
        return;
    }
    if let Err(e) = state.storage.mute_replacement(chat_id, user_id).await {
        warn!(error = %e, "mute_replacement failed");
        // Don't claim success when the mute didn't persist, otherwise the
        // button looks working while notices keep coming.
        ack_query(state, q, Some(t.save_failed)).await;
        return;
    }
    // Delete the ephemeral notification itself via `deleteEphemeralMessage`
    // (regular `deleteMessage` does not work for ephemeral messages).
    if let Some(ephemeral_id) = ephemeral_id.or_else(|| query_ephemeral_id(q)) {
        delete_ephemeral(state, chat_id, user_id, ephemeral_id).await;
    }
    let params = AnswerCallbackQueryParams::builder()
        .callback_query_id(q.id.clone())
        .text(t.muted)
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

/// Ask Telegram for the delete right right in the "add to group" dialog. An
/// administrator bot also sees every message, so BotFather's privacy mode
/// needs no setup.
fn add_to_group_url(username: &str) -> String {
    format!("https://t.me/{username}?startgroup=true&admin=delete_messages")
}

/// The pitch with two examples for `/start` in a private chat, the manual
/// everywhere else.
async fn send_intro(state: &AppState, t: &Texts, chat_id: i64, intro: bool) {
    let text = if intro {
        t.intro_html()
    } else {
        fill(t.help_html, Lang::all_codes())
    };
    let mut params = SendMessageParams::builder()
        .chat_id(chat_id)
        .text(text)
        .parse_mode(ParseMode::Html)
        .build();
    if intro && let Some(username) = state.bot_username.as_deref() {
        let button = InlineKeyboardButton::builder()
            .text(t.add_to_group)
            .url(add_to_group_url(username))
            .build();
        params.reply_markup = Some(ReplyMarkup::InlineKeyboardMarkup(InlineKeyboardMarkup {
            inline_keyboard: vec![vec![button]],
            force_reply: None,
        }));
    }
    if let Err(e) = send_with_retry("intro", || state.api.send_message(&params)).await {
        warn!(error = %e, "failed to send intro");
        state.metrics.note_send_error();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_link_asks_for_delete_rights() {
        assert_eq!(
            add_to_group_url("keyreadbot"),
            "https://t.me/keyreadbot?startgroup=true&admin=delete_messages"
        );
    }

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

    fn mute_query(
        query_id: &str,
        from_id: u64,
        data: Option<&str>,
        message: Option<frankenstein::types::MaybeInaccessibleMessage>,
    ) -> frankenstein::types::CallbackQuery {
        let user = User::builder()
            .id(from_id)
            .is_bot(false)
            .first_name("User")
            .build();
        let mut q = frankenstein::types::CallbackQuery::builder()
            .id(query_id.to_string())
            .from(user)
            .chat_instance("inst".to_string())
            .build();
        q.data = data.map(|d| d.to_string());
        q.message = message;
        q
    }

    #[test]
    fn query_ephemeral_id_reads_attached_message() {
        // No message: nothing to fall back to.
        let q = mute_query("q", 42, Some("mute:-1001:42"), None);
        assert_eq!(query_ephemeral_id(&q), None);
        // Attached regular message carries the ephemeral id.
        let msg = Message::builder()
            .message_id(0)
            .date(1)
            .chat(
                Chat::builder()
                    .id(-1001)
                    .type_field(ChatType::Supergroup)
                    .build(),
            )
            .ephemeral_message_id(9)
            .build();
        let q = mute_query(
            "q",
            42,
            Some("mute:-1001:42"),
            Some(frankenstein::types::MaybeInaccessibleMessage::Message(
                Box::new(msg),
            )),
        );
        assert_eq!(query_ephemeral_id(&q), Some(9));
    }

    /// The mute button end to end through a mock Telegram server: pressing
    /// "Не уведомлять снова" must persist the mute (future notices stop),
    /// delete the ephemeral notice, and answer the query, even for old
    /// 3-part buttons (fallback to the query's own message id), while
    /// garbage and foreign presses still ack so the spinner never hangs.
    /// Also covers `send_ephemeral` patching the button with the assigned
    /// ephemeral id (both notice kinds share it now).
    #[tokio::test]
    async fn mute_button_mutes_deletes_and_always_acks() {
        use std::sync::{Arc, Mutex};

        use crate::config::Config;
        use crate::detection::{DetectionConfig, Engine};
        use crate::state::{AppState, Metrics};
        use crate::storage::Storage;

        let dir = std::env::temp_dir().join(format!(
            "keyread-mute-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let send_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let edit_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let delete_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let answer_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));

        // sendMessage answers with a fixed ephemeral id, like Telegram does
        // for ephemeral sends.
        let echo = Message::builder()
            .message_id(0)
            .date(1)
            .chat(
                Chat::builder()
                    .id(-1001)
                    .type_field(ChatType::Supergroup)
                    .build(),
            )
            .ephemeral_message_id(77)
            .build();
        let echo_json = serde_json::to_value(&echo).unwrap();
        let send_bodies_route = send_bodies.clone();
        let edit_bodies_route = edit_bodies.clone();
        let delete_bodies_route = delete_bodies.clone();
        let answer_bodies_route = answer_bodies.clone();
        let app = axum::Router::new()
            .route(
                "/sendMessage",
                axum::routing::post(move |body: axum::body::Bytes| {
                    let send_bodies_route = send_bodies_route.clone();
                    let echo_json = echo_json.clone();
                    async move {
                        send_bodies_route
                            .lock()
                            .unwrap()
                            .push(serde_json::from_slice(&body).expect("sendMessage body is JSON"));
                        axum::Json(serde_json::json!({"ok": true, "result": echo_json}))
                    }
                }),
            )
            .route(
                "/editEphemeralMessageReplyMarkup",
                axum::routing::post(move |body: axum::body::Bytes| {
                    let edit_bodies_route = edit_bodies_route.clone();
                    async move {
                        edit_bodies_route
                            .lock()
                            .unwrap()
                            .push(serde_json::from_slice(&body).expect("edit body is JSON"));
                        axum::Json(serde_json::json!({"ok": true, "result": true}))
                    }
                }),
            )
            .route(
                "/deleteEphemeralMessage",
                axum::routing::post(move |body: axum::body::Bytes| {
                    let delete_bodies_route = delete_bodies_route.clone();
                    async move {
                        delete_bodies_route
                            .lock()
                            .unwrap()
                            .push(serde_json::from_slice(&body).expect("delete body is JSON"));
                        axum::Json(serde_json::json!({"ok": true, "result": true}))
                    }
                }),
            )
            .route(
                "/answerCallbackQuery",
                axum::routing::post(move |body: axum::body::Bytes| {
                    let answer_bodies_route = answer_bodies_route.clone();
                    async move {
                        answer_bodies_route
                            .lock()
                            .unwrap()
                            .push(serde_json::from_slice(&body).expect("answer body is JSON"));
                        axum::Json(serde_json::json!({"ok": true, "result": true}))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let api = frankenstein::client_reqwest::Bot::new_url(format!("http://{addr}"));
        let cfg = Config {
            bot_token: "test".to_string(),
            db_path: dir.join("test.db"),
            enabled_langs: vec![Lang::Ru],
            reply_template: "{translation}".to_string(),
            threshold_nats: 1.0,
            health_port: 0,
            admin_ids: vec![],
        };
        let storage = Storage::open(&dir.join("test.db")).await.unwrap();
        let engine = Engine::new(DetectionConfig::default(), vec![Lang::Ru]);
        let state = AppState::new(
            cfg,
            api,
            None,
            engine,
            storage,
            std::sync::Arc::new(Metrics::default()),
        );

        // Both notice kinds patch the button with the assigned ephemeral id.
        let id = send_ephemeral(&state, i18n::texts(Lang::Ru), -1001, 42, "notice")
            .await
            .unwrap();
        assert_eq!(id, Some(77));
        let edits: Vec<serde_json::Value> = edit_bodies.lock().unwrap().clone();
        assert_eq!(edits.len(), 1, "{edits:?}");
        let kb = &edits[0]["reply_markup"]["inline_keyboard"][0][0];
        assert_eq!(kb["callback_data"], "mute:-1001:42:77", "{edits:?}");

        // Fresh 4-part button: mutes, deletes that exact ephemeral message,
        // and toasts success.
        assert!(!state.storage.is_replacement_muted(-1001, 42).await);
        mute_replacement_callback(
            &state,
            &mute_query("q1", 42, Some("mute:-1001:42:77"), None),
        )
        .await;
        assert!(state.storage.is_replacement_muted(-1001, 42).await);
        let deletes: Vec<serde_json::Value> = delete_bodies.lock().unwrap().clone();
        assert_eq!(deletes.len(), 1, "{deletes:?}");
        assert_eq!(deletes[0]["chat_id"], -1001, "{deletes:?}");
        assert_eq!(deletes[0]["receiver_user_id"], 42, "{deletes:?}");
        assert_eq!(deletes[0]["ephemeral_message_id"], 77, "{deletes:?}");
        let answers: Vec<serde_json::Value> = answer_bodies.lock().unwrap().clone();
        assert_eq!(answers.len(), 1, "{answers:?}");
        assert_eq!(answers[0]["callback_query_id"], "q1", "{answers:?}");
        assert!(
            answers[0]["text"]
                .as_str()
                .unwrap_or_default()
                .contains(i18n::texts(Lang::En).muted),
            "{answers:?}"
        );

        // Old 3-part button (patch never landed): still mutes and deletes
        // via the query's own message id.
        let msg = Message::builder()
            .message_id(0)
            .date(1)
            .chat(
                Chat::builder()
                    .id(-1002)
                    .type_field(ChatType::Supergroup)
                    .build(),
            )
            .ephemeral_message_id(9)
            .build();
        let with_msg = Some(frankenstein::types::MaybeInaccessibleMessage::Message(
            Box::new(msg),
        ));
        mute_replacement_callback(
            &state,
            &mute_query("q2", 43, Some("mute:-1002:43"), with_msg),
        )
        .await;
        assert!(state.storage.is_replacement_muted(-1002, 43).await);
        let deletes: Vec<serde_json::Value> = delete_bodies.lock().unwrap().clone();
        assert_eq!(deletes.len(), 2, "{deletes:?}");
        assert_eq!(deletes[1]["ephemeral_message_id"], 9, "{deletes:?}");
        let answers: Vec<serde_json::Value> = answer_bodies.lock().unwrap().clone();
        assert_eq!(answers.len(), 2, "{answers:?}");
        assert_eq!(answers[1]["callback_query_id"], "q2", "{answers:?}");

        // Garbage payload and foreign presses: no mute, no delete, but the
        // spinner is still dismissed (an ack goes out).
        mute_replacement_callback(&state, &mute_query("q3", 99, Some("mute:garbage"), None)).await;
        mute_replacement_callback(&state, &mute_query("q4", 99, Some("mute:-1003:44"), None)).await;
        assert!(!state.storage.is_replacement_muted(-1003, 44).await);
        assert!(!state.storage.is_replacement_muted(-1003, 99).await);
        let deletes: Vec<serde_json::Value> = delete_bodies.lock().unwrap().clone();
        assert_eq!(
            deletes.len(),
            2,
            "garbage/foreign must not delete: {deletes:?}"
        );
        let answers: Vec<serde_json::Value> = answer_bodies.lock().unwrap().clone();
        assert_eq!(answers.len(), 4, "every press must ack: {answers:?}");
        assert_eq!(answers[2]["callback_query_id"], "q3", "{answers:?}");
        assert_eq!(answers[3]["callback_query_id"], "q4", "{answers:?}");
    }

    #[test]
    fn escape_html_escapes_specials() {
        assert_eq!(escape_html("a<b>&c"), "a&lt;b&gt;&amp;c");
        assert_eq!(escape_html("привет"), "привет");
    }

    /// End-to-end `/logs` delivery through a mock Telegram server: every
    /// `sendMessage` body is recorded, so this fails if an HTML answer ever
    /// goes out as plain text again (the `<pre>`-shown-literally bug).
    /// Covers both paths: plain send in DM, ephemeral send in groups.
    #[tokio::test]
    async fn logs_answers_are_sent_as_html() {
        use std::sync::{Arc, Mutex};

        use crate::config::Config;
        use crate::detection::{DetectionConfig, Engine};
        use crate::state::{AppState, Metrics};
        use crate::storage::Storage;

        // Log file and sqlite side by side (the db name must not match the
        // log prefix, or latest_log_file would pick it up).
        let dir = std::env::temp_dir().join(format!("keyread-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("keyread.log.2026-10-05"),
            "2026-10-05T21:12:38.111Z  INFO keyread::bot::handlers: layout slip detected chat=-1001 pair=ru->uk\n\
             2026-10-05T21:13:00.000Z  INFO keyread::bot::handlers: layout slip detected chat=-1002 pair=en->ru\n",
        )
        .unwrap();
        // handle_logs reads this at call time; no other test touches it.
        // SAFETY: this test runs single-threaded with respect to LOG_FILE
        // reads and no other test touches the variable.
        unsafe { std::env::set_var("LOG_FILE", dir.join("keyread.log")) };

        let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let echo = Message::builder()
            .message_id(1)
            .date(1)
            .chat(Chat::builder().id(1).type_field(ChatType::Private).build())
            .build();
        let echo_json = serde_json::to_value(&echo).unwrap();
        let member_json = serde_json::json!({
            "status": "administrator",
            "user": {"id": 7, "is_bot": false, "first_name": "Owner"},
            "can_be_edited": false,
            "is_anonymous": false,
            "can_manage_chat": true,
            "can_delete_messages": true,
            "can_manage_video_chats": false,
            "can_restrict_members": false,
            "can_promote_members": false,
            "can_change_info": false,
            "can_invite_users": false,
            "can_send_welcome_messages": false,
        });
        let bodies_send = bodies.clone();
        let app = axum::Router::new()
            .route(
                "/sendMessage",
                axum::routing::post(
                    move |body: axum::body::Bytes| {
                        let bodies_send = bodies_send.clone();
                        let echo_json = echo_json.clone();
                        async move {
                            bodies_send.lock().unwrap().push(
                                serde_json::from_slice(&body).expect("sendMessage body is JSON"),
                            );
                            axum::Json(serde_json::json!({"ok": true, "result": echo_json}))
                        }
                    },
                ),
            )
            .route(
                "/getChatMember",
                axum::routing::post(move || {
                    let member_json = member_json.clone();
                    async move {
                        axum::Json(serde_json::json!({"ok": true, "result": member_json}))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let api = frankenstein::client_reqwest::Bot::new_url(format!("http://{addr}"));
        let cfg = Config {
            bot_token: "test".to_string(),
            db_path: dir.join("test.db"),
            enabled_langs: vec![Lang::Ru],
            reply_template: "{translation}".to_string(),
            threshold_nats: 1.0,
            health_port: 0,
            admin_ids: vec![7],
        };
        let storage = Storage::open(&dir.join("test.db")).await.unwrap();
        let engine = Engine::new(DetectionConfig::default(), vec![Lang::Ru]);
        let state = AppState::new(
            cfg,
            api,
            None,
            engine,
            storage,
            std::sync::Arc::new(Metrics::default()),
        );

        fn incoming(chat_id: i64, chat_type: ChatType, user_id: u64, text: &str) -> Message {
            let user = User::builder()
                .id(user_id)
                .is_bot(false)
                .first_name("Owner")
                .build();
            Message::builder()
                .message_id(11)
                .date(1)
                .chat(Chat::builder().id(chat_id).type_field(chat_type).build())
                .maybe_from(Some(user))
                .text(text)
                .build()
        }

        // DM: plain send; group: ephemeral send visible only to the invoker.
        command(
            &state,
            &incoming(7, ChatType::Private, 7, "/logs"),
            Command::Logs,
        )
        .await;
        command(
            &state,
            &incoming(-1001, ChatType::Supergroup, 7, "/logs"),
            Command::Logs,
        )
        .await;
        // Manual translation in a group: ephemeral too, but with no keyboard,
        // the mute button belongs to replacement-mode notices only.
        command(
            &state,
            &incoming(-1001, ChatType::Supergroup, 7, "/l"),
            Command::L("z pfvtnbk".to_string()),
        )
        .await;
        // Plain message in DM: auto-translated like /l, no command needed.
        message(&state, &incoming(7, ChatType::Private, 7, "z pfvtnbk")).await;
        // Stranger's /logs: flat denial, visible to nobody else anyway.
        command(
            &state,
            &incoming(8, ChatType::Private, 8, "/logs"),
            Command::Logs,
        )
        .await;

        let calls = bodies.clone();
        // Snapshot instead of a held guard: nothing may live across awaits.
        let snapshot: Vec<serde_json::Value> = calls.lock().unwrap().clone();
        assert_eq!(snapshot.len(), 5, "{snapshot:?}");

        // DM answer: HTML, no ephemeral wrapper.
        assert_eq!(snapshot[0]["parse_mode"], "HTML", "{snapshot:?}");
        let dm_text = snapshot[0]["text"].as_str().expect("text is a string");
        assert!(dm_text.contains("<pre>"), "{dm_text}");
        assert!(
            snapshot[0].get("ephemeral_message_parameters").is_none(),
            "{snapshot:?}"
        );

        // Group answer: HTML inside the ephemeral wrapper, scoped to the user
        // and to this chat's lines only.
        assert_eq!(snapshot[1]["parse_mode"], "HTML", "{snapshot:?}");
        assert_eq!(
            snapshot[1]["ephemeral_message_parameters"]["receiver_user_id"], 7,
            "{snapshot:?}"
        );
        let group_text = snapshot[1]["text"].as_str().expect("text is a string");
        assert!(group_text.contains("21:12:38"), "{group_text}");
        assert!(!group_text.contains("21:13:00"), "{group_text}");
        assert!(!group_text.contains("2026-10-05T"), "{group_text}");
        assert!(
            snapshot[1].get("reply_markup").is_none(),
            "logs carry no buttons: {snapshot:?}"
        );

        // /l answer: ephemeral, HTML-free plain text, and no keyboard at all.
        assert!(
            snapshot[2]["ephemeral_message_parameters"]["receiver_user_id"] == 7,
            "{snapshot:?}"
        );
        assert!(
            snapshot[2].get("reply_markup").is_none(),
            "mute button leaked onto /l: {snapshot:?}"
        );

        // DM auto-translation: plain reply with the forced (/l-equivalent)
        // translation, no command involved.
        assert!(
            snapshot[3].get("parse_mode").is_none(),
            "plain translation needs no parse mode: {snapshot:?}"
        );
        let dm_auto = snapshot[3]["text"].as_str().expect("text is a string");
        assert!(dm_auto.contains("я заметил"), "{dm_auto}");

        // Stranger gets nothing but a denial, sent as a plain message.
        assert!(
            snapshot[4].get("parse_mode").is_none(),
            "denial needs no parse mode: {snapshot:?}"
        );
        assert!(
            snapshot[4].get("ephemeral_message_parameters").is_none(),
            "{snapshot:?}"
        );
        let denied = snapshot[4]["text"].as_str().expect("text is a string");
        assert_eq!(denied, i18n::texts(Lang::En).no_access);
        assert!(!denied.contains("<pre>"), "{denied}");

        // Blocked source layout: "ріба" is Russian typed in the Ukrainian
        // layout (ы→і), so it must translate to "рыба" unblocked (proving
        // the sample is alive) and stay silent once Ukrainian is excluded.
        state
            .storage
            .set_replace_messages(-2001, false)
            .await
            .unwrap();
        let text = "ріба";
        let before = calls.lock().unwrap().len();
        message(&state, &incoming(-2001, ChatType::Supergroup, 7, text)).await;
        let snap: Vec<serde_json::Value> = calls.lock().unwrap().clone();
        assert_eq!(snap.len(), before + 1, "sample must fire: {snap:?}");
        let fired = snap
            .last()
            .and_then(|v| v["text"].as_str())
            .unwrap_or_default();
        assert!(fired.contains("рыба"), "uk->ru expected: {fired}");
        state.storage.set_blocked(-2001, &[Lang::Uk]).await.unwrap();
        message(&state, &incoming(-2001, ChatType::Supergroup, 7, text)).await;
        let snap: Vec<serde_json::Value> = calls.lock().unwrap().clone();
        assert_eq!(
            snap.len(),
            before + 1,
            "blocked source must not fire: {snap:?}"
        );
    }

    #[test]
    fn short_log_time_keeps_only_clock() {
        assert_eq!(
            short_log_time("2026-10-05T21:12:38.735602Z  INFO keyread: starting"),
            "21:12:38  INFO keyread: starting"
        );
        // No fractional part, date-only time and garbage pass through sanely.
        assert_eq!(short_log_time("2026-10-05T21:12:38Z  x"), "21:12:38  x");
        assert_eq!(
            short_log_time("2026-10-05T21:12:38+02:00  x"),
            "21:12:38  x"
        );
        assert_eq!(short_log_time("2026-10-05T21:12:38.1Z"), "21:12:38");
        assert_eq!(short_log_time("not a timestamp"), "not a timestamp");
        assert_eq!(
            short_log_time("2026-13-05T99:99:99Z  x"),
            "2026-13-05T99:99:99Z  x"
        );
        assert_eq!(short_log_time(""), "");
    }

    #[test]
    fn logs_html_wraps_escaped_short_lines_in_pre() {
        let html = logs_html("keyread.log.2026-10-05", &["2026-10-05T21:12:38Z  a<b"]);
        assert!(html.starts_with("<pre>"), "{html}");
        assert!(html.ends_with("</pre>"), "{html}");
        assert!(html.contains("21:12:38  a&lt;b"), "{html}");
        assert!(!html.contains("2026-10-05T"), "{html}");
    }

    #[test]
    fn day_suffix_and_label() {
        assert!(is_day_suffix("2026-10-07"));
        assert!(!is_day_suffix("2026-10-7"));
        assert!(!is_day_suffix("keyread.log"));
        // Shape only: impossible dates pass here, day_label rejects them.
        assert!(is_day_suffix("2026-13-40"));
        assert_eq!(day_label("2026-10-07"), "7.10");
        assert_eq!(day_label("2026-01-01"), "1.01");
        assert_eq!(day_label("2026-05-23"), "23.05");
        assert_eq!(day_label("2026-13-40"), "2026-13-40");
        assert_eq!(day_label("garbage"), "garbage");
    }

    #[test]
    fn logs_keyboard_links_neighbors_only() {
        let days = vec![
            "2026-10-04".to_string(),
            "2026-10-05".to_string(),
            "2026-10-06".to_string(),
        ];
        // Middle day: previous and next, no button for the current one.
        let kb = logs_keyboard(false, 7, 7, 0, &days, "2026-10-05").unwrap();
        let row = &kb.inline_keyboard[0];
        assert_eq!(row.len(), 2);
        assert_eq!(
            row[0].callback_data.as_deref(),
            Some("logs:d:7:7:2026-10-04")
        );
        assert!(row[0].text.contains("4.10"), "{}", row[0].text);
        assert_eq!(
            row[1].callback_data.as_deref(),
            Some("logs:d:7:7:2026-10-06")
        );
        assert!(row[1].text.contains("6.10"), "{}", row[1].text);
        // Edges have a single neighbor; a single day has no keyboard.
        let first = logs_keyboard(false, 7, 7, 0, &days, "2026-10-04").unwrap();
        assert_eq!(first.inline_keyboard[0].len(), 1);
        assert!(
            first.inline_keyboard[0][0]
                .callback_data
                .as_deref()
                .unwrap()
                .ends_with("2026-10-05")
        );
        let last = logs_keyboard(true, -1001, 7, 9, &days, "2026-10-06").unwrap();
        let row = &last.inline_keyboard[0];
        assert_eq!(row.len(), 1);
        assert_eq!(
            row[0].callback_data.as_deref(),
            Some("logs:e:-1001:7:9:2026-10-05")
        );
        assert!(logs_keyboard(false, 7, 7, 0, &days[..1], "2026-10-04").is_none());
        assert!(logs_keyboard(false, 7, 7, 0, &days, "2026-10-09").is_none());
    }

    #[test]
    fn not_modified_matcher() {
        use frankenstein::response::{ErrorResponse, ResponseParameters};
        let same = frankenstein::Error::Api(ErrorResponse {
            ok: false,
            description: "Bad Request: message is not modified: specified new message content and reply markup are exactly the same as a current content and reply markup of the message".to_string(),
            error_code: 400,
            parameters: None,
        });
        assert!(is_not_modified(&same));
        let other = frankenstein::Error::Api(ErrorResponse {
            ok: false,
            description: "Bad Request: message to edit not found".to_string(),
            error_code: 400,
            parameters: Some(ResponseParameters {
                migrate_to_chat_id: None,
                retry_after: None,
            }),
        });
        assert!(!is_not_modified(&other));
    }

    #[test]
    fn parse_logs_nav_roundtrips_and_rejects_garbage() {
        let nav = parse_logs_nav("logs:d:7:7:2026-10-04").unwrap();
        assert!(!nav.ephemeral);
        assert_eq!((nav.chat_id, nav.user_id, nav.lid), (7, 7, 0));
        assert_eq!(nav.date, "2026-10-04");
        let nav = parse_logs_nav("logs:e:-1001:7:9:2026-10-04").unwrap();
        assert!(nav.ephemeral);
        assert_eq!((nav.chat_id, nav.user_id, nav.lid), (-1001, 7, 9));
        assert!(parse_logs_nav("logs:x:7:7:2026-10-04").is_none());
        assert!(parse_logs_nav("logs:d:7:7:../evil").is_none());
        assert!(parse_logs_nav("logs:d:7:7").is_none());
        assert!(parse_logs_nav("logs:e:7:7:not-a-date").is_none());
        assert!(parse_logs_nav("logs:e:7:7:abc:2026-10-04").is_none());
        assert!(parse_logs_nav("mute:-1001:42").is_none());
    }

    #[test]
    fn log_day_files_lists_dated_only_oldest_first() {
        let dir = std::env::temp_dir().join(format!(
            "keyread-days-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "keyread.log.2026-10-06",
            "keyread.log",
            "other.log.2026-10-05",
            "keyread.log.2026-10-04",
        ] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let days = log_day_files(&dir, "keyread.log");
        assert_eq!(
            days.iter().map(|(d, _)| d.as_str()).collect::<Vec<_>>(),
            vec!["2026-10-04", "2026-10-06"]
        );
        assert!(days.iter().all(|(_, p)| p.is_file()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn chat_with(langs: Option<Vec<Lang>>, blocked: Vec<Lang>) -> ChatSettings {
        ChatSettings {
            langs,
            blocked,
            ..Default::default()
        }
    }

    fn user_with(langs: Option<Vec<Lang>>, blocked: Vec<Lang>) -> UserSettings {
        UserSettings {
            langs,
            blocked,
            ..Default::default()
        }
    }

    #[test]
    fn effective_targets_prefers_chat_then_user_then_default() {
        let defaults = vec![Lang::En, Lang::Ru, Lang::Uk];
        // Chat explicit wins over personal.
        assert_eq!(
            effective_targets(
                &chat_with(Some(vec![Lang::Ru]), vec![]),
                &user_with(Some(vec![Lang::Uk]), vec![]),
                &defaults,
            ),
            vec![Lang::Ru]
        );
        // No chat selection: personal applies.
        assert_eq!(
            effective_targets(
                &chat_with(None, vec![]),
                &user_with(Some(vec![Lang::Uk]), vec![]),
                &defaults,
            ),
            vec![Lang::Uk]
        );
        // Neither: operator default.
        assert_eq!(
            effective_targets(
                &chat_with(None, vec![]),
                &user_with(None, vec![]),
                &defaults,
            ),
            defaults
        );
    }

    #[test]
    fn corrections_allowed_pins_both_rules() {
        // Personal OFF → off for that author everywhere (even in an
        // enabled chat); chat OFF → off for everyone in it.
        assert!(corrections_allowed(true, true));
        assert!(!corrections_allowed(true, false));
        assert!(!corrections_allowed(false, true));
        assert!(!corrections_allowed(false, false));
    }

    #[test]
    fn effective_targets_ignores_blocklists() {
        let defaults = vec![Lang::En, Lang::Ru, Lang::Uk];
        // Blocked languages stay valid targets: the blocklist constrains the
        // detected source layout, not the intended language.
        assert_eq!(
            effective_targets(
                &chat_with(None, vec![Lang::Ru]),
                &user_with(None, vec![Lang::Uk]),
                &defaults,
            ),
            defaults
        );
    }

    #[test]
    fn source_block_comes_from_either_side() {
        // Either blocklist vetoes corrections *from* that language.
        assert!(is_source_blocked(
            &chat_with(None, vec![Lang::Uk]),
            &user_with(None, vec![]),
            Lang::Uk
        ));
        assert!(is_source_blocked(
            &chat_with(None, vec![]),
            &user_with(None, vec![Lang::Uk]),
            Lang::Uk
        ));
        // Other languages are unaffected.
        assert!(!is_source_blocked(
            &chat_with(None, vec![Lang::Uk]),
            &user_with(None, vec![Lang::Uk]),
            Lang::Ru
        ));
        assert!(!is_source_blocked(
            &chat_with(None, vec![]),
            &user_with(None, vec![]),
            Lang::Uk
        ));
    }

    #[test]
    fn welcome_text_mentions_replacement_only_where_on() {
        let plain = welcome_text(i18n::texts(Lang::Ru), false);
        assert!(plain.contains("/l"), "{plain}");
        assert!(!plain.contains("удаляется"), "{plain}");
        let replace = welcome_text(i18n::texts(Lang::Ru), true);
        assert!(replace.contains("удаляется"), "{replace}");
    }

    fn entity(kind: MessageEntityType, offset: u16, length: u16) -> MessageEntity {
        MessageEntity {
            type_field: kind,
            offset,
            length,
            url: None,
            user: None,
            language: None,
            custom_emoji_id: None,
            unix_time: None,
            date_time_format: None,
        }
    }

    #[test]
    fn mask_noisy_spans_hides_code_and_links() {
        let text = "глянь https://x.y/p и `print(1)`";
        let entities = vec![
            entity(MessageEntityType::Url, 6, 13),
            entity(MessageEntityType::Code, 22, 10),
        ];
        let masked = mask_noisy_spans(text, Some(&entities));
        assert!(!masked.contains("https"), "{masked}");
        assert!(!masked.contains("print"), "{masked}");
        assert!(masked.contains("глянь"), "{masked}");
    }

    #[test]
    fn mask_noisy_spans_counts_utf16_units() {
        // The emoji is two UTF-16 units, so the URL starts at offset 3.
        // Naive char counting would eat into it or leave a tail.
        let text = "😀 https://x.y";
        let entities = vec![entity(MessageEntityType::Url, 3, 11)];
        let masked = mask_noisy_spans(text, Some(&entities));
        assert!(masked.starts_with("😀 "), "{masked}");
        assert!(!masked.contains("https"), "{masked}");
    }

    #[test]
    fn mask_noisy_spans_ignores_malformed_and_plain_text() {
        let entities = vec![entity(MessageEntityType::Url, 100, 5)];
        assert_eq!(mask_noisy_spans("z pfvtnbk", Some(&entities)), "z pfvtnbk");
        assert_eq!(mask_noisy_spans("z pfvtnbk", None), "z pfvtnbk");
        // Bold and mentions are translatable context, not noise.
        let entities = vec![entity(MessageEntityType::Bold, 0, 1)];
        assert_eq!(mask_noisy_spans("z pfvtnbk", Some(&entities)), "z pfvtnbk");
    }

    #[test]
    fn has_noisy_spans_flags_only_code_and_links() {
        assert!(!has_noisy_spans(None));
        assert!(!has_noisy_spans(Some(&[entity(
            MessageEntityType::Bold,
            0,
            1
        )])));
        for kind in [
            MessageEntityType::Pre,
            MessageEntityType::Code,
            MessageEntityType::Url,
            MessageEntityType::TextLink,
        ] {
            assert!(has_noisy_spans(Some(&[entity(kind, 0, 1)])));
        }
    }

    #[test]
    fn render_caption_reply_keeps_short_translations_whole() {
        let caption = render_caption_reply(42, "Иван", "я заметил");
        assert!(
            caption.contains("<a href=\"tg://user?id=42\">Иван</a>"),
            "{caption}"
        );
        assert!(caption.contains("я заметил"), "{caption}");
        assert!(!caption.contains('…'), "{caption}");
    }

    #[test]
    fn render_caption_reply_truncates_to_caption_budget() {
        let long = "x".repeat(2000);
        let caption = render_caption_reply(7, "А", &long);
        // Visible budget: 1000 chars for name + ": " + translation,
        // so 996 content chars plus a trailing mark.
        assert!(
            caption.chars().last().is_some_and(|c| c != 'x'),
            "ellipsis missing: {caption}"
        );
        assert!(caption.contains(&"x".repeat(996)), "{caption}");
        assert!(!caption.contains(&"x".repeat(997)), "{caption}");
    }

    /// A bot state wired to a local Telegram stand-in that accepts every
    /// call and records it as `(method, body)`.
    async fn recording_state(
        name: &str,
    ) -> (
        AppState,
        std::sync::Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>,
    ) {
        use crate::detection::{DetectionConfig, Engine};
        let calls: std::sync::Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>> =
            Default::default();
        let recorded = calls.clone();
        let app =
            axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
                let recorded = recorded.clone();
                async move {
                    let method = uri.path().trim_start_matches('/').to_string();
                    let result = match method.as_str() {
                        "getMyDescription" => serde_json::json!({"description": ""}),
                        "getMyShortDescription" => serde_json::json!({"short_description": ""}),
                        "sendMessage" => serde_json::json!({
                            "message_id": 1, "date": 1, "chat": {"id": 1, "type": "private"}
                        }),
                        _ => serde_json::json!(true),
                    };
                    let body = serde_json::from_slice(&body).unwrap_or_default();
                    recorded.lock().unwrap().push((method, body));
                    axum::Json(serde_json::json!({"ok": true, "result": result}))
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = std::env::temp_dir().join(format!("keyread-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = crate::config::Config {
            bot_token: "test".to_string(),
            db_path: dir.join("test.db"),
            enabled_langs: vec![Lang::Ru],
            reply_template: "{translation}".to_string(),
            threshold_nats: 1.0,
            health_port: 0,
            admin_ids: Vec::new(),
        };
        let storage = crate::storage::Storage::open(&cfg.db_path).await.unwrap();
        let state = AppState::new(
            cfg,
            frankenstein::client_reqwest::Bot::new_url(format!("http://{addr}")),
            Some("keyreadbot".to_string()),
            Engine::new(DetectionConfig::default(), vec![Lang::Ru]),
            storage,
            Default::default(),
        );
        (state, calls)
    }

    #[tokio::test]
    async fn first_message_speaks_the_language_of_the_user() {
        let (state, calls) = recording_state("start").await;
        let start = |id: u64, code: Option<&str>| -> Message {
            let mut from = serde_json::json!({"id": id, "is_bot": false, "first_name": "U"});
            if let Some(code) = code {
                from["language_code"] = code.into();
            }
            serde_json::from_value(serde_json::json!({
                "message_id": 1, "date": 1, "text": "/start", "from": from,
                "chat": {"id": id, "type": "private"}
            }))
            .unwrap()
        };
        // User 5 has a German app but picked Italian in the settings.
        state
            .storage
            .set_user_bot_lang(5, Some(Lang::It))
            .await
            .unwrap();
        let cases = [
            (1, Some("de"), Lang::De),
            (2, Some("uk"), Lang::Uk),
            (3, Some("pt-br"), Lang::En),
            (4, None, Lang::En),
            (5, Some("de"), Lang::It),
        ];
        for (id, code, _) in cases {
            update(&state, &start(id, code)).await;
        }
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), cases.len(), "{calls:?}");
        for ((method, body), (_, code, lang)) in calls.iter().zip(cases) {
            let t = i18n::texts(lang);
            assert_eq!(method, "sendMessage");
            assert_eq!(body["text"], t.intro_html(), "{code:?}");
            assert_eq!(
                body["reply_markup"]["inline_keyboard"][0][0]["text"], t.add_to_group,
                "{code:?}"
            );
        }
    }

    #[tokio::test]
    async fn profile_is_published_in_every_language() {
        let (state, calls) = recording_state("profile").await;
        commands::sync_profile(&state).await;
        let calls = calls.lock().unwrap();
        for method in ["setMyCommands", "setMyDescription", "setMyShortDescription"] {
            let mut codes: Vec<&str> = calls
                .iter()
                .filter(|(m, _)| m == method)
                .map(|(_, body)| body["language_code"].as_str().unwrap_or("default"))
                .collect();
            codes.sort();
            let all = ["de", "default", "en", "es", "fr", "he", "it", "ru", "uk"];
            assert_eq!(codes, all, "{method}");
        }
    }
}
