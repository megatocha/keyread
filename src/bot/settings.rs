//! Rich settings menu (Bot API 10.1/10.3): a minimal root view where each
//! row opens a submenu with a full explanation, plus native in-message
//! buttons, sent via `sendRichMessage` and refreshed via `editMessageText`.
//!
//! Backend notes: callback actions are parsed into a typed enum, button
//! presses are allowed to chat administrators only, and re-rendering is
//! idempotent ("message is not modified" is treated as success).

use frankenstein::AsyncTelegramApi;
use frankenstein::methods::{
    AnswerCallbackQueryParams, DeleteMessageParams, EditMessageTextParams, GetChatMemberParams,
    SendRichMessageParams,
};
use frankenstein::rich_message::InputRichMessage;
use frankenstein::types::{Chat, ChatMember, ReplyParameters, User};
use tracing::warn;

use crate::i18n::{self, Texts, fill};
use crate::layouts::{ALL_LANGS, Lang};
use crate::state::AppState;
use crate::storage::{ChatSettings, UserSettings};

use super::send_with_retry;

/// Which config the menu edits: the chat's shared config (groups, admins
/// only) or the user's personal config (DM with the bot, always allowed).
/// The DM switch follows the user into every chat, subject to per-setting
/// priority (personal correction switch, group languages/replacement).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    Chat,
    User,
}

fn layer_of(chat: &Chat) -> Layer {
    if matches!(chat.type_field, frankenstein::types::ChatType::Private) {
        Layer::User
    } else {
        Layer::Chat
    }
}

/// What one menu screen shows, regardless of the layer it edits.
struct MenuData {
    enabled: bool,
    langs: Option<Vec<Lang>>,
    blocked: Vec<Lang>,
    /// Personal menu (private chat): also offers the interface language.
    personal: bool,
}

impl From<&ChatSettings> for MenuData {
    fn from(s: &ChatSettings) -> Self {
        Self {
            enabled: s.enabled,
            langs: s.langs.clone(),
            blocked: s.blocked.clone(),
            personal: false,
        }
    }
}

impl From<&UserSettings> for MenuData {
    fn from(s: &UserSettings) -> Self {
        Self {
            enabled: s.enabled,
            langs: s.langs.clone(),
            blocked: s.blocked.clone(),
            personal: true,
        }
    }
}

fn lang_label(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "English",
        Lang::Ru => "Русский",
        Lang::Uk => "Українська",
        Lang::De => "Deutsch",
        Lang::Fr => "Français",
        Lang::Es => "Español",
        Lang::It => "Italiano",
        Lang::He => "עברית",
    }
}

/// The selection a language list actually resolves to, clipped to the
/// globally enabled set.
fn effective_langs(langs: Option<&[Lang]>, enabled: &[Lang]) -> Vec<Lang> {
    match langs {
        None => enabled.to_vec(),
        Some(list) => list
            .iter()
            .filter(|l| enabled.contains(l))
            .copied()
            .collect(),
    }
}

fn langs_label(t: &Texts, effective: &[Lang], enabled: &[Lang]) -> String {
    if effective.is_empty() {
        return t.nothing.into();
    }
    if effective.len() == enabled.len() {
        return t.all.into();
    }
    effective
        .iter()
        .map(|l| l.code())
        .collect::<Vec<_>>()
        .join(", ")
}

fn lang_selected(langs: Option<&[Lang]>, lang: Lang) -> bool {
    langs.is_none_or(|list| list.contains(&lang))
}

/// Rich menu message, laid out right to left for Hebrew.
fn rich(t: &Texts, html: String) -> InputRichMessage {
    InputRichMessage::builder()
        .html(html)
        .is_rtl(t.lang == Lang::He)
        .build()
}

fn on_off(t: &Texts, on: bool) -> &'static str {
    if on { t.on } else { t.off }
}

fn back_button(t: &Texts, data: &str) -> String {
    callback_button(t.back, data, Some("link"))
}

/// Red "turn off" or green "turn on", whichever applies.
fn toggle_button(t: &Texts, on: bool, data: &str) -> String {
    if on {
        callback_button(t.turn_off, data, Some("danger"))
    } else {
        callback_button(t.turn_on, data, Some("success"))
    }
}

/// Two buttons per row keep long language lists compact.
fn button_grid(buttons: &[String]) -> String {
    buttons
        .chunks(2)
        .map(|pair| button_row(&pair.concat(), "left"))
        .collect()
}

/// One language of a list, with a check mark when selected.
fn lang_button(lang: Lang, selected: bool, data: &str) -> String {
    let mark = if selected { "✅" } else { "▫️" };
    callback_button(
        &format!("{mark} {}", lang_label(lang)),
        data,
        selected.then_some("success"),
    )
}

fn button_row(buttons: &str, align: &str) -> String {
    format!("<tg-button-row align=\"{align}\">{buttons}</tg-button-row>")
}

fn callback_button(label: &str, data: &str, style: Option<&str>) -> String {
    let label = escape_html(label);
    match style {
        Some(style) => format!(
            "<tg-button type=\"callback_data\" style=\"{style}\" data=\"{data}\">{label}</tg-button>"
        ),
        None => format!("<tg-button type=\"callback_data\" data=\"{data}\">{label}</tg-button>"),
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn is_group_chat(chat: &Chat) -> bool {
    matches!(
        chat.type_field,
        frankenstein::types::ChatType::Group | frankenstein::types::ChatType::Supergroup
    )
}

/// Human "time ago", abbreviated so no pluralization is needed.
/// Pure function of two unix timestamps (seconds) for testability.
fn relative_time(t: &Texts, now_unix: i64, then_unix: i64) -> String {
    const MIN: i64 = 60;
    const HOUR: i64 = 3600;
    const DAY: i64 = 86_400;
    let [secs, mins, hours, days, months, years] = t.ago;
    match now_unix.saturating_sub(then_unix) {
        d if d < 10 => t.just_now.into(),
        d if d < MIN => fill(secs, d),
        d if d < HOUR => fill(mins, d / MIN),
        d if d < DAY => fill(hours, d / HOUR),
        d if d < 30 * DAY => fill(days, d / DAY),
        d if d < 365 * DAY => fill(months, d / (30 * DAY)),
        d => fill(years, d / (365 * DAY)),
    }
}

/// Days since the Unix epoch (Howard Hinnant's days-from-civil). Needed
/// because the bot has no date-time dependency; inputs are validated by the
/// caller.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Parse SQLite `datetime('now')` (`YYYY-MM-DD HH:MM:SS`, UTC) into a unix
/// timestamp. Returns `None` for anything else.
fn parse_sqlite_utc(s: &str) -> Option<i64> {
    let (date, time) = s.split_once(' ')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    if d.next().is_some() {
        return None;
    }
    let mut t = time.split(':');
    let (hh, mm, ss): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    if t.next().is_some() {
        return None;
    }
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    if hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    Some(days_from_civil(y, m, day) * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// Time of the last correction: a native `<tg-time format="r">` entity (the client
/// renders it relative to now, in its own locale, and keeps it live) with
/// our server-side relative string as the fallback text for old clients.
/// Unparseable input falls back to the raw timestamp as before.
fn last_seen(t: &Texts, raw: &str) -> String {
    match parse_sqlite_utc(raw) {
        Some(ts) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(ts);
            format!(
                "<tg-time unix=\"{ts}\" format=\"r\">{}</tg-time>",
                escape_html(&relative_time(t, now, ts))
            )
        }
        None => format!("{} UTC", escape_html(raw)),
    }
}

/// Send a fresh settings menu as a rich-message reply (invoked by /settings
/// or the "настройки" text alias). In a DM it edits the caller's personal
/// layer (always allowed); elsewhere the chat layer. Actions live in native
/// in-message buttons (Bot API 10.3), details stay editable via
/// `editMessageText`.
pub async fn send_menu(
    state: &AppState,
    chat: &Chat,
    reply_to: Option<i32>,
    invoker: Option<&User>,
) {
    let t = i18n::for_user(state, invoker).await;
    let layer = layer_of(chat);
    let is_group = is_group_chat(chat);
    let (menu, replace) = match layer {
        Layer::User => {
            // Private chat id coincides with the user id; prefer the
            // explicit invoker when present.
            let user = state
                .storage
                .user_settings(invoker.map_or(chat.id as u64, |u| u.id))
                .await
                .unwrap_or_default();
            (MenuData::from(&user), None)
        }
        Layer::Chat => {
            let settings = state
                .storage
                .chat_settings(chat.id)
                .await
                .unwrap_or_default();
            let replace = is_group.then_some(settings.replace_messages);
            (MenuData::from(&settings), replace)
        }
    };
    let html = root_html(t, &menu, &state.cfg.enabled_langs, replace);
    let rich_message = rich(t, html);
    let params = SendRichMessageParams::builder()
        .chat_id(chat.id)
        .rich_message(rich_message)
        .reply_parameters(ReplyParameters {
            message_id: reply_to,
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
        .disable_notification(true)
        .build();
    if let Err(e) = send_with_retry("rich settings menu", || {
        state.api.send_rich_message(&params)
    })
    .await
    {
        warn!(error = %e, "failed to send rich settings menu");
        state.metrics.note_send_error();
    }
}

/// Root settings view: one quiet line per setting, each opening a submenu
/// with a full explanation. No state tables, no inline details: the value
/// shown on each button is the current state. `replace` is `Some` only for
/// the chat layer in groups (replacement is a group behavior).
fn root_html(t: &Texts, menu: &MenuData, enabled: &[Lang], replace: Option<bool>) -> String {
    let effective = effective_langs(menu.langs.as_deref(), enabled);
    let label = langs_label(t, &effective, enabled);
    let mut html = format!("<h3>{}</h3><p>{}</p>", t.settings, t.settings_lead);
    // First row: correction + languages; second row: replacement (groups) or
    // interface language (private chat) + stats.
    let on_btn = callback_button(
        &fill(t.correction_btn, on_off(t, menu.enabled)),
        "s:correction",
        None,
    );
    let langs_btn = callback_button(&fill(t.targets_btn, label), "s:langs", None);
    html.push_str(&button_row(&format!("{on_btn}{langs_btn}"), "left"));
    let stats_btn = callback_button(t.stats, "s:stats", Some("link"));
    let second = if let Some(replace) = replace {
        callback_button(
            &fill(t.replace_btn, on_off(t, replace)),
            "s:replacement",
            None,
        )
    } else if menu.personal {
        callback_button(&fill(t.bot_lang_btn, lang_label(t.lang)), "s:ui", None)
    } else {
        String::new()
    };
    html.push_str(&button_row(&format!("{second}{stats_btn}"), "left"));
    html
}

/// Automatic correction submenu: what the bot actually does, stated plainly.
/// The personal layer acts only for the invoker, in every chat; the chat
/// layer acts for the whole chat.
fn correction_html(t: &Texts, on: bool, layer: Layer, is_group: bool) -> String {
    let (typed, meant) = t.examples[0];
    let mut html = format!(
        "<h3>{}</h3><p>{}</p>",
        t.correction_title,
        fill(&fill(t.correction_text, typed), meant)
    );
    if is_group {
        html.push_str(&format!("<p>{}</p>", t.correction_group_html));
    } else {
        html.push_str(&format!("<p>{}</p>", t.correction_private));
    }
    if layer == Layer::User {
        html.push_str(&format!("<p>{}</p>", t.correction_personal));
    }
    // Action and back share one row: less vertical sprawl.
    html.push_str(&button_row(
        &format!(
            "{}{}",
            back_button(t, "s:menu"),
            toggle_button(t, on, "s:onoff")
        ),
        "left",
    ));
    html
}

/// Replacement submenu (groups only): what replacement does and needs.
fn replacement_html(t: &Texts, replace: bool) -> String {
    let mut html = format!(
        "<h3>{}</h3><p>{}</p><p>{}</p>",
        t.replace_title, t.replace_text, t.replace_rights_html
    );
    html.push_str(&button_row(
        &format!(
            "{}{}",
            back_button(t, "s:menu"),
            toggle_button(t, replace, "s:replace")
        ),
        "left",
    ));
    html
}

/// Interface language submenu (private chat only). `picked` is the user's
/// own choice, `app` the language of their Telegram.
fn bot_lang_html(t: &Texts, picked: Option<Lang>, app: Lang) -> String {
    let mut html = format!("<h3>{}</h3><p>{}</p>", t.bot_lang_title, t.bot_lang_text);
    let mark = if picked.is_none() { "✅" } else { "▫️" };
    html.push_str(&button_row(
        &callback_button(
            &format!("{mark} {}", fill(t.bot_lang_auto, lang_label(app))),
            "s:ui:auto",
            picked.is_none().then_some("success"),
        ),
        "left",
    ));
    html.push_str(&button_grid(&ALL_LANGS.map(|lang| {
        lang_button(lang, picked == Some(lang), &format!("s:ui:{}", lang.code()))
    })));
    html.push_str(&button_row(&back_button(t, "s:menu"), "left"));
    html
}

/// The per-chat correction statistics view as rich HTML: totals, a compact
/// per-layout-pair table and a top-authors leaderboard.
fn stats_html(
    t: &Texts,
    stats: &[(String, i64)],
    total: i64,
    last_correction_at: Option<&str>,
    top: &[(String, i64)],
) -> String {
    let mut html = format!(
        "<h3>{}</h3><p>{}</p>",
        t.stats,
        fill(t.stats_total, format!("<b>{total}</b>"))
    );
    if let Some(last) = last_correction_at {
        let last = format!("<b>{}</b>", last_seen(t, last));
        html.push_str(&format!("<p>{}</p>", fill(t.stats_last, last)));
    }
    if stats.is_empty() {
        html.push_str(&format!("<p>{}</p>", t.stats_empty));
    } else {
        let max = stats.iter().map(|(_, c)| *c).max().unwrap_or(0);
        html.push_str(&format!(
            "<table compact><caption>{}</caption>",
            t.stats_pairs
        ));
        for (pair, count) in stats {
            html.push_str(&format!(
                "<tr><td><b>{}</b></td><td>{count}</td><td>{}</td></tr>",
                escape_html(pair),
                escape_html(&bar(*count, max)),
            ));
        }
        html.push_str("</table>");
    }
    if !top.is_empty() {
        let max = top.iter().map(|(_, c)| *c).max().unwrap_or(0);
        html.push_str(&format!(
            "<table compact><caption>{}</caption>",
            t.stats_top
        ));
        for (name, count) in top {
            html.push_str(&format!(
                "<tr><td><b>{}</b></td><td>{count}</td><td>{}</td></tr>",
                escape_html(name),
                escape_html(&bar(*count, max)),
            ));
        }
        html.push_str("</table>");
    }
    html.push_str(&button_row(&back_button(t, "s:menu"), "left"));
    html
}

/// Fixed bar width in cells: every bar occupies exactly this many columns,
/// so the table column fits all rows evenly instead of leaving ragged empty
/// tails after short bars. Fractional fullness uses the Unicode eighths
/// (`▏`..`▉` + `█`).
const STAT_BAR_WIDTH: usize = 10;

/// Parts for a fractional cell, index = remainder 1..=7.
const BAR_PARTS: [&str; 7] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉"];

/// A fixed-width inline bar for the stats view, scaled to the largest count.
/// Always exactly `STAT_BAR_WIDTH` chars: full blocks, at most one partial
/// block, then spaces. Zero/unknown input yields a blank bar (keeps rows
/// aligned instead of collapsing the column).
fn bar(count: i64, max: i64) -> String {
    if max <= 0 || count <= 0 {
        return " ".repeat(STAT_BAR_WIDTH);
    }
    let total_sub = STAT_BAR_WIDTH * 8;
    let units = ((count as f64 / max as f64) * total_sub as f64).round() as usize;
    let units = units.clamp(1, total_sub);
    let full = units / 8;
    let rest = units % 8;
    let mut s = "█".repeat(full);
    if rest > 0 {
        s.push_str(BAR_PARTS[rest - 1]);
    }
    while s.chars().count() < STAT_BAR_WIDTH {
        s.push(' ');
    }
    s
}

fn langs_html(t: &Texts, menu: &MenuData, enabled: &[Lang]) -> String {
    let mut html = format!("<h3>{}</h3><p>{}</p>", t.targets_title, t.targets_text);
    let buttons: Vec<String> = enabled
        .iter()
        .map(|lang| {
            lang_button(
                *lang,
                lang_selected(menu.langs.as_deref(), *lang),
                &format!("s:lang:{}", lang.code()),
            )
        })
        .collect();
    html.push_str(&button_grid(&buttons));
    let blocked_label = if menu.blocked.is_empty() {
        t.none.to_string()
    } else {
        menu.blocked
            .iter()
            .map(|l| l.code())
            .collect::<Vec<_>>()
            .join(", ")
    };
    html.push_str(&button_row(
        &callback_button(&fill(t.exceptions_btn, blocked_label), "s:blocks", None),
        "left",
    ));
    html.push_str(&button_row(
        &format!(
            "{}{}",
            back_button(t, "s:menu"),
            callback_button(t.flip, "s:flip", Some("primary")),
        ),
        "left",
    ));
    html
}

/// Blocked-languages view: layouts the bot must never correct *from*. Text
/// typed in them is not treated as a typo, for deliberate language mixing.
fn blocks_html(t: &Texts, blocked: &[Lang], enabled: &[Lang]) -> String {
    let mut html = format!(
        "<h3>{}</h3><p>{}</p>",
        t.exceptions_title, t.exceptions_text
    );
    let buttons: Vec<String> = enabled
        .iter()
        .map(|lang| {
            lang_button(
                *lang,
                blocked.contains(lang),
                &format!("s:block:{}", lang.code()),
            )
        })
        .collect();
    html.push_str(&button_grid(&buttons));
    html.push_str(&button_row(&back_button(t, "s:langs"), "left"));
    html
}

/// Edit the rich settings menu in place via `editMessageText` with a new
/// `rich_message`. Editing with identical content is a normal outcome.
async fn refresh(state: &AppState, t: &Texts, chat_id: i64, message_id: i32, html: String) {
    let rich_message = rich(t, html);
    let params = EditMessageTextParams::builder()
        .chat_id(chat_id)
        .message_id(message_id)
        .rich_message(rich_message)
        .build();
    if let Err(e) = send_with_retry("edit settings menu", || {
        state.api.edit_message_text(&params)
    })
    .await
    {
        // Editing with identical content is a normal outcome, not an error.
        if !e.to_string().contains("message is not modified") {
            warn!(error = %e, "failed to refresh rich settings menu");
        }
    }
}

/// Typed callback actions for the settings menu. Callback data format:
/// `s:<action>[:<argument>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    ToggleEnabled,
    ToggleReplacement,
    OpenCorrection,
    OpenReplacement,
    OpenLangs,
    ToggleLang(Lang),
    FlipAll,
    OpenBlocks,
    ToggleBlock(Lang),
    OpenBotLang,
    /// `None` = follow the Telegram app.
    SetBotLang(Option<Lang>),
    Stats,
    Root,
    Close,
}

/// Stable metric label for a settings-menu action (`toggle_lang:he` keeps
/// the language, still a bounded set).
fn callback_name(action: &MenuAction) -> String {
    match action {
        MenuAction::ToggleEnabled => "toggle_enabled".to_string(),
        MenuAction::ToggleReplacement => "toggle_replacement".to_string(),
        MenuAction::OpenCorrection => "open_correction".to_string(),
        MenuAction::OpenReplacement => "open_replacement".to_string(),
        MenuAction::OpenLangs => "open_langs".to_string(),
        MenuAction::ToggleLang(lang) => format!("toggle_lang:{}", lang.code()),
        MenuAction::FlipAll => "flip_all".to_string(),
        MenuAction::OpenBlocks => "open_blocks".to_string(),
        MenuAction::ToggleBlock(lang) => format!("toggle_block:{}", lang.code()),
        MenuAction::OpenBotLang => "open_bot_lang".to_string(),
        MenuAction::SetBotLang(lang) => {
            format!("set_bot_lang:{}", lang.map_or("auto", Lang::code))
        }
        MenuAction::Stats => "stats".to_string(),
        MenuAction::Root => "root".to_string(),
        MenuAction::Close => "close".to_string(),
    }
}

fn parse_action(data: &str) -> Option<MenuAction> {
    let parts: Vec<&str> = data.split(':').collect();
    if parts.first() != Some(&"s") || parts.len() < 2 {
        return None;
    }
    match parts[1] {
        "onoff" => Some(MenuAction::ToggleEnabled),
        "replace" => Some(MenuAction::ToggleReplacement),
        "correction" => Some(MenuAction::OpenCorrection),
        "replacement" => Some(MenuAction::OpenReplacement),
        "langs" => Some(MenuAction::OpenLangs),
        "flip" => Some(MenuAction::FlipAll),
        "blocks" => Some(MenuAction::OpenBlocks),
        "block" => Some(MenuAction::ToggleBlock(parts.get(2)?.parse::<Lang>().ok()?)),
        "ui" => match parts.get(2) {
            None => Some(MenuAction::OpenBotLang),
            Some(&"auto") => Some(MenuAction::SetBotLang(None)),
            Some(code) => Some(MenuAction::SetBotLang(Some(code.parse().ok()?))),
        },
        "stats" => Some(MenuAction::Stats),
        "menu" => Some(MenuAction::Root),
        "close" => Some(MenuAction::Close),
        "lang" => Some(MenuAction::ToggleLang(parts.get(2)?.parse::<Lang>().ok()?)),
        _ => None,
    }
}

/// Load the menu data for whichever layer this chat edits.
async fn load_menu(state: &AppState, layer: Layer, chat_id: i64, user_id: u64) -> MenuData {
    match layer {
        Layer::User => MenuData::from(
            &state
                .storage
                .user_settings(user_id)
                .await
                .unwrap_or_default(),
        ),
        Layer::Chat => MenuData::from(
            &state
                .storage
                .chat_settings(chat_id)
                .await
                .unwrap_or_default(),
        ),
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
    let t = i18n::for_user(state, Some(&q.from)).await;
    let Some(action) = parse_action(data) else {
        let params = AnswerCallbackQueryParams::builder()
            .callback_query_id(q.id.clone())
            .text(t.unknown_action)
            .show_alert(true)
            .build();
        if let Err(e) = state.api.answer_callback_query(&params).await {
            warn!(error = %e, "answer_callback_query failed");
        }
        return;
    };
    // Personal settings belong to the invoker (it's their DM); chat
    // settings may only be changed by chat administrators.
    let layer = layer_of(&message.chat);
    if layer == Layer::Chat && !can_manage_settings(state, &message.chat, &q.from).await {
        let params = AnswerCallbackQueryParams::builder()
            .callback_query_id(q.id.clone())
            .text(t.admins_only)
            .show_alert(true)
            .build();
        if let Err(e) = state.api.answer_callback_query(&params).await {
            warn!(error = %e, "answer_callback_query failed");
        }
        return;
    }

    let chat_id = message.chat.id;
    let menu_message_id = message.message_id;
    let user_id = q.from.id;
    let enabled_langs = state.cfg.enabled_langs.clone();
    let is_group = is_group_chat(&message.chat);
    let menu = load_menu(state, layer, chat_id, user_id).await;
    state.metrics.note_callback(&callback_name(&action));

    match action {
        MenuAction::OpenCorrection => {
            refresh(
                state,
                t,
                chat_id,
                menu_message_id,
                correction_html(t, menu.enabled, layer, is_group),
            )
            .await;
            ack(state, q).await;
        }
        MenuAction::OpenReplacement => {
            // Replacement is a group behavior: the button is hidden in
            // private chats, but a stale menu may still carry it.
            let html = match layer {
                Layer::Chat if is_group => {
                    let replace = state
                        .storage
                        .chat_settings(chat_id)
                        .await
                        .map(|s| s.replace_messages)
                        .unwrap_or(true);
                    replacement_html(t, replace)
                }
                _ => root_html(t, &menu, &enabled_langs, None),
            };
            refresh(state, t, chat_id, menu_message_id, html).await;
            ack(state, q).await;
        }
        MenuAction::ToggleEnabled => {
            let enabled = !menu.enabled;
            let stored = match layer {
                Layer::User => state.storage.set_user_enabled(user_id, enabled).await,
                Layer::Chat => state.storage.set_enabled(chat_id, enabled).await,
            };
            if let Err(e) = stored {
                error_answer(state, t, q, e).await;
                return;
            }
            refresh(
                state,
                t,
                chat_id,
                menu_message_id,
                correction_html(t, enabled, layer, is_group),
            )
            .await;
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
                .text(fill(t.correction_btn, on_off(t, enabled)))
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
        }
        MenuAction::ToggleReplacement => {
            // Chat-only: a stale DM menu may still carry the button.
            if layer != Layer::Chat {
                refresh(
                    state,
                    t,
                    chat_id,
                    menu_message_id,
                    root_html(t, &menu, &enabled_langs, None),
                )
                .await;
                ack(state, q).await;
                return;
            }
            let current = state
                .storage
                .chat_settings(chat_id)
                .await
                .map(|s| s.replace_messages)
                .unwrap_or(true);
            let replace = !current;
            if let Err(e) = state.storage.set_replace_messages(chat_id, replace).await {
                error_answer(state, t, q, e).await;
                return;
            }
            refresh(
                state,
                t,
                chat_id,
                menu_message_id,
                replacement_html(t, replace),
            )
            .await;
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
                .text(fill(t.replace_btn, on_off(t, replace)))
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
        }
        MenuAction::Stats => {
            // The reads are independent: fire them concurrently.
            let (stats, top, chat) = tokio::join!(
                state.storage.pair_stats(chat_id),
                state.storage.user_top(chat_id, 5),
                state.storage.chat_settings(chat_id)
            );
            let chat = chat.unwrap_or_default();
            let html = stats_html(
                t,
                &stats.unwrap_or_default(),
                chat.corrections,
                chat.last_correction_at.as_deref(),
                &top.unwrap_or_default(),
            );
            refresh(state, t, chat_id, menu_message_id, html).await;
            ack(state, q).await;
        }
        MenuAction::OpenLangs | MenuAction::Root => {
            let html = if action == MenuAction::Root {
                let replace = match layer {
                    Layer::Chat if is_group => Some(
                        state
                            .storage
                            .chat_settings(chat_id)
                            .await
                            .map(|s| s.replace_messages)
                            .unwrap_or(true),
                    ),
                    _ => None,
                };
                root_html(t, &menu, &enabled_langs, replace)
            } else {
                langs_html(t, &menu, &enabled_langs)
            };
            refresh(state, t, chat_id, menu_message_id, html).await;
            ack(state, q).await;
        }
        MenuAction::ToggleLang(lang) => {
            let (new_langs, toast) =
                compute_toggle_lang(t, &enabled_langs, menu.langs.as_deref(), lang);
            let stored = match layer {
                Layer::User => {
                    state
                        .storage
                        .set_user_langs(user_id, new_langs.as_deref())
                        .await
                }
                Layer::Chat => state.storage.set_langs(chat_id, new_langs.as_deref()).await,
            };
            if let Err(e) = stored {
                error_answer(state, t, q, e).await;
                return;
            }
            let menu = load_menu(state, layer, chat_id, user_id).await;
            let html = langs_html(t, &menu, &enabled_langs);
            refresh(state, t, chat_id, menu_message_id, html).await;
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
            let new_langs = invert_langs(menu.langs.as_deref(), &enabled_langs);
            let stored = match layer {
                Layer::User => {
                    state
                        .storage
                        .set_user_langs(user_id, new_langs.as_deref())
                        .await
                }
                Layer::Chat => state.storage.set_langs(chat_id, new_langs.as_deref()).await,
            };
            if let Err(e) = stored {
                error_answer(state, t, q, e).await;
                return;
            }
            let menu = load_menu(state, layer, chat_id, user_id).await;
            let html = langs_html(t, &menu, &enabled_langs);
            refresh(state, t, chat_id, menu_message_id, html).await;
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
                .text(flip_toast(t, menu.langs.as_deref()))
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
        }
        MenuAction::OpenBlocks => {
            let html = blocks_html(t, &menu.blocked, &enabled_langs);
            refresh(state, t, chat_id, menu_message_id, html).await;
            ack(state, q).await;
        }
        MenuAction::ToggleBlock(lang) => {
            let (blocked, toast) = compute_toggle_blocked(t, &menu.blocked, lang);
            let stored = match layer {
                Layer::User => state.storage.set_user_blocked(user_id, &blocked).await,
                Layer::Chat => state.storage.set_blocked(chat_id, &blocked).await,
            };
            if let Err(e) = stored {
                error_answer(state, t, q, e).await;
                return;
            }
            let menu = load_menu(state, layer, chat_id, user_id).await;
            let html = blocks_html(t, &menu.blocked, &enabled_langs);
            refresh(state, t, chat_id, menu_message_id, html).await;
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
                .text(toast)
                .build();
            if let Err(e) = state.api.answer_callback_query(&params).await {
                warn!(error = %e, "answer_callback_query failed");
            }
        }
        MenuAction::OpenBotLang | MenuAction::SetBotLang(_) => {
            // Personal only: a group menu never carries these buttons.
            if layer != Layer::User {
                ack(state, q).await;
                return;
            }
            if let MenuAction::SetBotLang(lang) = action
                && let Err(e) = state.storage.set_user_bot_lang(user_id, lang).await
            {
                error_answer(state, t, q, e).await;
                return;
            }
            let picked = state
                .storage
                .user_settings(user_id)
                .await
                .unwrap_or_default()
                .bot_lang;
            let app = i18n::detect(q.from.language_code.as_deref());
            // The menu switches to the new language right away.
            let t = i18n::texts(picked.unwrap_or(app));
            let html = bot_lang_html(t, picked, app);
            refresh(state, t, chat_id, menu_message_id, html).await;
            ack(state, q).await;
        }
        MenuAction::Close => {
            let params = DeleteMessageParams::builder()
                .chat_id(chat_id)
                .message_id(menu_message_id)
                .build();
            if let Err(e) =
                send_with_retry("delete settings menu", || state.api.delete_message(&params)).await
            {
                warn!(error = %e, "failed to delete settings menu");
            }
            let params = AnswerCallbackQueryParams::builder()
                .callback_query_id(q.id.clone())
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
    match send_with_retry("get chat member", || state.api.get_chat_member(&params)).await {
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

/// Toggle one language in a target-language restriction.
/// Returns the new selection and a toast text.
fn compute_toggle_lang(
    t: &Texts,
    enabled: &[Lang],
    current: Option<&[Lang]>,
    lang: Lang,
) -> (Option<Vec<Lang>>, String) {
    // In "all" mode (langs = None) deselecting one language starts the
    // restriction with everything else.
    match current {
        None => (
            Some(
                enabled
                    .iter()
                    .copied()
                    .filter(|l| *l != lang)
                    .collect::<Vec<_>>(),
            ),
            fill(t.target_removed, lang_label(lang)),
        ),
        Some(list) => {
            let mut langs = list.to_vec();
            if let Some(pos) = langs.iter().position(|l| *l == lang) {
                langs.remove(pos);
                // An empty selection is a valid state ("переводим никуда"),
                // matching the Переключить-всё semantics.
                (Some(langs), fill(t.target_removed, lang_label(lang)))
            } else {
                langs.push(lang);
                langs.sort();
                langs.dedup();
                if langs.len() == enabled.len() {
                    (None, fill(t.target_added_all, lang_label(lang)))
                } else {
                    (Some(langs), fill(t.target_added, lang_label(lang)))
                }
            }
        }
    }
}

/// Toggle one language in the blocklist. Returns the new list and a toast.
fn compute_toggle_blocked(t: &Texts, current: &[Lang], lang: Lang) -> (Vec<Lang>, String) {
    let mut out = current.to_vec();
    let toast = if let Some(pos) = out.iter().position(|l| *l == lang) {
        out.remove(pos);
        fill(t.exception_removed, lang_label(lang))
    } else {
        out.push(lang);
        out.sort();
        out.dedup();
        fill(t.exception_added, lang_label(lang))
    };
    (out, toast)
}

/// Invert the language selection for "Переключить всё": all ↔ none, a
/// partial set → its complement. A full set always collapses to "all"
/// (`None`), so inverting "nothing" reports all languages instead of
/// listing every code as if it were a partial pick.
fn invert_langs(current: Option<&[Lang]>, enabled: &[Lang]) -> Option<Vec<Lang>> {
    match current {
        None => Some(Vec::new()),
        Some([]) => None,
        Some(list) => {
            let complement: Vec<Lang> = enabled
                .iter()
                .copied()
                .filter(|l| !list.contains(l))
                .collect();
            if complement.is_empty() || complement.len() == enabled.len() {
                None
            } else {
                Some(complement)
            }
        }
    }
}

/// Toast for the inverted selection: each message maps to a distinct
/// effective state (all / none / true partial).
fn flip_toast(t: &Texts, new_langs: Option<&[Lang]>) -> String {
    match new_langs {
        None => t.flipped_all.to_string(),
        Some([]) => t.flipped_none.to_string(),
        Some(langs) => {
            let codes = langs
                .iter()
                .map(|l| l.code())
                .collect::<Vec<_>>()
                .join(", ");
            fill(t.flipped, codes)
        }
    }
}

/// Silent callback answer: dismisses the client's loading spinner on
/// navigation actions that have no toast to show.
async fn ack(state: &AppState, q: &frankenstein::types::CallbackQuery) {
    let params = AnswerCallbackQueryParams::builder()
        .callback_query_id(q.id.clone())
        .build();
    if let Err(e) = state.api.answer_callback_query(&params).await {
        warn!(error = %e, "answer_callback_query failed");
    }
}

async fn error_answer(
    state: &AppState,
    t: &Texts,
    q: &frankenstein::types::CallbackQuery,
    e: anyhow::Error,
) {
    warn!(error = %e, "settings update failed");
    let params = AnswerCallbackQueryParams::builder()
        .callback_query_id(q.id.clone())
        .text(t.save_failed)
        .show_alert(true)
        .build();
    if let Err(e) = state.api.answer_callback_query(&params).await {
        warn!(error = %e, "answer_callback_query failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static RU: &Texts = &crate::i18n::ru::TEXTS;

    #[test]
    fn parse_action_accepts_all_buttons() {
        assert_eq!(parse_action("s:onoff"), Some(MenuAction::ToggleEnabled));
        assert_eq!(
            parse_action("s:correction"),
            Some(MenuAction::OpenCorrection)
        );
        assert_eq!(
            parse_action("s:replacement"),
            Some(MenuAction::OpenReplacement)
        );
        assert_eq!(parse_action("s:langs"), Some(MenuAction::OpenLangs));
        assert_eq!(parse_action("s:menu"), Some(MenuAction::Root));
        assert_eq!(parse_action("s:flip"), Some(MenuAction::FlipAll));
        assert_eq!(parse_action("s:blocks"), Some(MenuAction::OpenBlocks));
        assert_eq!(
            parse_action("s:block:uk"),
            Some(MenuAction::ToggleBlock(Lang::Uk))
        );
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

    fn sample_langs() -> Vec<Lang> {
        vec![Lang::En, Lang::Ru]
    }

    fn rows(html: &str) -> Vec<&str> {
        html.split("<tg-button-row").skip(1).collect()
    }

    fn sample_menu() -> MenuData {
        MenuData {
            enabled: true,
            langs: None,
            blocked: Vec::new(),
            personal: false,
        }
    }

    #[test]
    fn root_html_is_minimal_and_opens_submenus() {
        let html = root_html(RU, &sample_menu(), &sample_langs(), Some(true));
        assert!(html.contains("<h3>"), "heading missing: {html}");
        assert!(!html.contains("<table"), "no state table on root: {html}");
        assert!(
            !html.contains("<details>"),
            "no inline details on root: {html}"
        );
        for data in ["s:correction", "s:langs", "s:replacement", "s:stats"] {
            assert!(
                html.contains(&format!("data=\"{data}\"")),
                "button {data} missing: {html}"
            );
        }
        // First row pairs correction with languages, second replacement
        // with stats.
        let rows = rows(&html);
        assert!(
            rows.iter()
                .any(|r| r.contains("s:correction") && r.contains("s:langs")),
            "correction+langs not paired: {html}"
        );
        assert!(
            rows.iter()
                .any(|r| r.contains("s:replacement") && r.contains("s:stats")),
            "replacement+stats not paired: {html}"
        );
        assert!(!html.contains("s:close"), "close removed: {html}");
        assert!(!html.contains("Закрыть"), "close removed: {html}");
        // Toggles live in submenus now, not on the root.
        assert!(!html.contains("data=\"s:onoff\""), "{html}");
        assert!(!html.contains("data=\"s:replace\""), "{html}");
        // Short state labels.
        assert!(html.contains("вкл."), "short label missing: {html}");
        assert!(!html.contains("включено"), "long label left: {html}");
        assert!(!html.contains("включена"), "long label left: {html}");
        // Every row is left-aligned.
        assert!(
            rows.iter().all(|r| r.starts_with(" align=\"left\"")),
            "rows not left: {html}"
        );
    }

    #[test]
    fn root_html_in_private_chat_hides_replace_row() {
        let html = root_html(RU, &sample_menu(), &sample_langs(), None);
        assert!(!html.contains("s:replacement"), "replace leaked: {html}");
        assert!(!html.contains("s:replace"), "replace leaked: {html}");
        assert!(!html.contains("disabled"), "no disabled clutter: {html}");
        assert!(
            rows(&html)
                .iter()
                .any(|r| r.contains("s:correction") && r.contains("s:langs")),
            "correction+langs not paired: {html}"
        );
    }

    #[test]
    fn bot_language_is_offered_only_in_the_personal_menu() {
        let group = root_html(RU, &sample_menu(), &sample_langs(), Some(true));
        assert!(!group.contains("s:ui"), "{group}");
        let menu = MenuData {
            personal: true,
            ..sample_menu()
        };
        let personal = root_html(RU, &menu, &sample_langs(), None);
        assert!(personal.contains("Язык бота: Русский"), "{personal}");
    }

    #[test]
    fn bot_language_menu_marks_the_choice() {
        let auto = bot_lang_html(RU, None, Lang::De);
        assert!(auto.contains("✅ Как в Telegram (Deutsch)"), "{auto}");
        assert_eq!(auto.matches('✅').count(), 1, "{auto}");
        let picked = bot_lang_html(RU, Some(Lang::Fr), Lang::De);
        assert!(picked.contains("✅ Français"), "{picked}");
        assert_eq!(picked.matches('✅').count(), 1, "{picked}");
        for lang in ALL_LANGS {
            assert_eq!(
                parse_action(&format!("s:ui:{}", lang.code())),
                Some(MenuAction::SetBotLang(Some(lang)))
            );
        }
        assert_eq!(
            parse_action("s:ui:auto"),
            Some(MenuAction::SetBotLang(None))
        );
        assert_eq!(parse_action("s:ui"), Some(MenuAction::OpenBotLang));
        assert_eq!(parse_action("s:ui:xx"), None);
    }

    #[test]
    fn root_html_shows_short_off_labels() {
        let menu = MenuData {
            enabled: false,
            langs: None,
            blocked: Vec::new(),
            personal: false,
        };
        let html = root_html(RU, &menu, &sample_langs(), Some(false));
        assert!(html.contains("выкл."), "short off label missing: {html}");
        assert!(!html.contains("выключено"), "long label left: {html}");
        assert!(!html.contains("выключена"), "long label left: {html}");
    }

    #[test]
    fn navigation_uses_minimal_symbols() {
        let html = root_html(RU, &sample_menu(), &sample_langs(), Some(true));
        assert!(!html.contains("Закрыть"), "close gone: {html}");
        let langs = langs_html(RU, &sample_menu(), &sample_langs());
        assert!(langs.contains("◄  Назад"), "back label: {langs}");
        assert!(langs.contains("⇄ Переключить всё"), "flip label: {langs}");
        assert!(!langs.contains('🔀'), "shuffle emoji left: {langs}");
        assert!(!html.contains('↩'), "back emoji left: {html}");
    }

    #[test]
    fn correction_submenu_explains_and_toggles() {
        let on = correction_html(RU, true, Layer::Chat, true);
        assert!(on.contains("z pfvtnbk"), "example missing: {on}");
        assert!(on.contains("Выключить"), "action label missing: {on}");
        assert!(on.contains("style=\"danger\""), "disable is red: {on}");
        assert!(
            rows(&on).iter().any(|r| {
                r.contains("s:onoff")
                    && r.contains("s:menu")
                    && r.find("s:menu") < r.find("s:onoff")
            }),
            "back before toggle: {on}"
        );
        let off = correction_html(RU, false, Layer::Chat, true);
        assert!(off.contains("Включить"), "action label missing: {off}");
        assert!(
            off.contains("style=\"success\""),
            "cta style missing: {off}"
        );
    }

    #[test]
    fn correction_submenu_hints_replacement_in_private_chats() {
        let group = correction_html(RU, true, Layer::Chat, true);
        assert!(
            !group.contains("только в группах"),
            "hint leaks into groups: {group}"
        );
        let private = correction_html(RU, true, Layer::User, false);
        assert!(
            private.contains("Замена сообщений доступна только в группах."),
            "hint missing in private: {private}"
        );
        assert!(
            private.contains("только для вас"),
            "personal scope missing: {private}"
        );
        assert!(
            !group.contains("только для вас"),
            "personal scope leaks into groups: {group}"
        );
    }

    #[test]
    fn replacement_submenu_explains_and_toggles() {
        let html = replacement_html(RU, true);
        assert!(
            html.contains("администратора"),
            "rights note missing: {html}"
        );
        assert!(html.contains("style=\"danger\""), "disable is red: {html}");
        assert!(
            rows(&html).iter().any(|r| {
                r.contains("s:replace")
                    && r.contains("s:menu")
                    && r.find("s:menu") < r.find("s:replace")
            }),
            "back before toggle: {html}"
        );
        assert!(
            !html.contains("data=\"s:close\""),
            "no close in submenu: {html}"
        );
    }

    #[test]
    fn langs_html_has_per_lang_callbacks_and_success_marks() {
        let html = langs_html(RU, &sample_menu(), &sample_langs());
        assert!(html.contains("data=\"s:lang:en\""));
        assert!(html.contains("data=\"s:lang:ru\""));
        assert!(html.contains("style=\"success\""), "selected mark missing");
        assert!(html.contains("data=\"s:flip\""));
        assert!(html.contains("data=\"s:menu\""));
        assert!(
            html.contains("data=\"s:blocks\""),
            "exceptions entry missing"
        );
        assert!(!html.contains("data=\"s:close\""), "no close in submenu");
    }

    #[test]
    fn stats_html_renders_compact_table_and_back_button() {
        let stats = vec![("en->ru".to_string(), 3), ("ru->en".to_string(), 1)];
        let top = vec![("Анна".to_string(), 5), ("Борис<script>".to_string(), 2)];
        let html = stats_html(RU, &stats, 4, Some("2026-09-30 10:00:00"), &top);
        // Rich table again: no monospace block.
        assert!(html.contains("<table compact>"));
        assert!(!html.contains("<pre>"), "mono left: {html}");
        assert!(html.contains("en-&gt;ru"), "pair not escaped: {html}");
        assert!(html.contains("Анна"), "leaderboard missing: {html}");
        assert!(
            html.contains("Борис&lt;script&gt;"),
            "name not escaped: {html}"
        );
        assert!(html.contains("data=\"s:menu\""));
        assert!(!html.contains("data=\"s:close\""), "no close in submenu");
        let empty = stats_html(RU, &[], 0, None, &[]);
        assert!(empty.contains("Статистики пока нет"));
        assert!(
            !empty.contains("Чаще всех"),
            "no empty leaderboard: {empty}"
        );
    }

    #[test]
    fn bar_is_fixed_width_with_partial_blocks() {
        // Full bar: exactly 10 full blocks, no partials, no padding.
        assert_eq!(bar(7, 7), "█".repeat(10));
        // Every bar is exactly 10 cells, so rows never wobble.
        for (count, max) in [(1, 7), (3, 7), (6, 7), (0, 7), (5, 0)] {
            assert_eq!(
                bar(count, max).chars().count(),
                STAT_BAR_WIDTH,
                "count={count} max={max}"
            );
        }
        // Fractional fullness uses a partial block, not rounding to full.
        let partial = bar(1, 8);
        assert!(partial.starts_with('█'), "min one full: {partial}");
        assert!(
            BAR_PARTS.iter().any(|p| partial.contains(p)),
            "partial block missing: {partial}"
        );
        // Zero input is blank but keeps the width (column stays aligned).
        assert_eq!(bar(0, 7), " ".repeat(STAT_BAR_WIDTH));
    }

    #[test]
    fn last_seen_uses_relative_tg_time() {
        let html = stats_html(RU, &[], 1, Some("2026-09-30 10:00:00"), &[]);
        let ts = parse_sqlite_utc("2026-09-30 10:00:00").unwrap();
        assert!(
            html.contains(&format!("<tg-time unix=\"{ts}\" format=\"r\">")),
            "native relative entity missing: {html}"
        );
        assert!(!html.contains(" UTC</b>"), "raw timestamp leaked: {html}");
        // Unparseable input keeps the old raw display.
        let broken = stats_html(RU, &[], 1, Some("not-a-date"), &[]);
        assert!(!broken.contains("<tg-time"), "{broken}");
        assert!(broken.contains("not-a-date"), "{broken}");
    }

    #[test]
    fn parse_sqlite_utc_handles_known_dates() {
        assert_eq!(parse_sqlite_utc("1970-01-01 00:00:00"), Some(0));
        assert_eq!(parse_sqlite_utc("2000-01-01 00:00:00"), Some(946_684_800));
        assert_eq!(parse_sqlite_utc(""), None);
        assert_eq!(parse_sqlite_utc("yesterday"), None);
        assert_eq!(parse_sqlite_utc("2026-09-30"), None);
        assert_eq!(parse_sqlite_utc("2026-13-01 00:00:00"), None);
        assert_eq!(parse_sqlite_utc("2026-09-30 25:00:00"), None);
        assert_eq!(parse_sqlite_utc("2026-09-30 10:00:00Z"), None);
    }

    #[test]
    fn relative_ru_tiers() {
        assert_eq!(relative_time(RU, 100, 100), "только что");
        assert_eq!(relative_time(RU, 100, 200), "только что");
        assert_eq!(relative_time(RU, 100, 60), "40 сек. назад");
        assert_eq!(relative_time(RU, 3600, 0), "1 ч. назад");
        assert_eq!(relative_time(RU, 3700, 100), "1 ч. назад");
        assert_eq!(relative_time(RU, 3700, 100 + 60), "59 мин. назад");
        assert_eq!(relative_time(RU, 90_000, 0), "1 дн. назад");
        assert_eq!(relative_time(RU, 40 * 86_400, 0), "1 мес. назад");
        assert_eq!(relative_time(RU, 400 * 86_400, 0), "1 г. назад");
    }

    #[test]
    fn flip_cycles_all_none_partial() {
        let enabled = sample_langs();
        // all → none → all, with matching toasts.
        assert_eq!(invert_langs(None, &enabled), Some(vec![]));
        assert_eq!(flip_toast(RU, Some(&[])), RU.flipped_none);
        assert_eq!(invert_langs(Some(&[]), &enabled), None);
        assert_eq!(flip_toast(RU, None), RU.flipped_all);
    }

    #[test]
    fn flip_never_reports_a_full_set_as_inverted() {
        let enabled = sample_langs();
        // partial → true complement…
        assert_eq!(
            invert_langs(Some(&[Lang::Ru]), &enabled),
            Some(vec![Lang::En])
        );
        assert_eq!(flip_toast(RU, Some(&[Lang::En])), "Выбраны: en");
        // …and a full explicit set collapses to "all", not to a listing.
        assert_eq!(invert_langs(Some(&[Lang::En, Lang::Ru]), &enabled), None);
        assert_eq!(flip_toast(RU, None), RU.flipped_all);
    }

    #[test]
    fn blocks_view_toggles_back_to_langs() {
        let enabled = vec![Lang::En, Lang::Ru, Lang::Uk];
        let html = blocks_html(RU, &[Lang::Uk], &enabled);
        assert!(html.contains("data=\"s:block:en\""));
        assert!(html.contains("data=\"s:block:uk\""));
        // Blocked language is checked, the other is not.
        assert!(html.contains("style=\"success\""), "marked missing: {html}");
        assert!(
            html.contains("data=\"s:langs\""),
            "back to langs missing: {html}"
        );
        assert!(
            !html.contains("data=\"s:menu\""),
            "must not jump to root: {html}"
        );
        let clean = blocks_html(RU, &[], &enabled);
        assert!(!clean.contains("style=\"success\""), "{clean}");
    }

    #[test]
    fn compute_toggle_blocked_adds_and_removes() {
        let (blocked, toast) = compute_toggle_blocked(RU, &[], Lang::Uk);
        assert_eq!(blocked, vec![Lang::Uk]);
        assert_eq!(toast, "Українська: больше не исправляю");
        let (blocked, toast) = compute_toggle_blocked(RU, &[Lang::Uk, Lang::Ru], Lang::Uk);
        assert_eq!(blocked, vec![Lang::Ru]);
        assert_eq!(toast, "Українська: снова исправляю");
    }

    #[test]
    fn menu_data_comes_from_either_layer() {
        let chat = ChatSettings {
            enabled: false,
            replace_messages: true,
            ..Default::default()
        };
        let from_chat = MenuData::from(&chat);
        assert!(!from_chat.enabled);
        let user = UserSettings {
            enabled: true,
            langs: Some(vec![Lang::Uk]),
            blocked: vec![Lang::He],
            bot_lang: None,
        };
        let from_user = MenuData::from(&user);
        assert_eq!(from_user.langs, Some(vec![Lang::Uk]));
        assert_eq!(from_user.blocked, vec![Lang::He]);
    }

    #[test]
    fn escape_html_escapes_markup() {
        assert_eq!(escape_html("a<b>&c"), "a&lt;b&gt;&amp;c");
    }
}
