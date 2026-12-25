//! Slash-command parsing. Frankenstein is a thin client, so command
//! routing is hand-rolled here: `/cmd`, `/cmd@this_bot` (case-insensitive),
//! and the remainder of the line as arguments.

use frankenstein::AsyncTelegramApi;
use frankenstein::client_reqwest::Bot;
use frankenstein::methods::{
    GetMyDescriptionParams, GetMyShortDescriptionParams, SetMyCommandsParams,
    SetMyDescriptionParams, SetMyShortDescriptionParams,
};
use frankenstein::types::BotCommand;
use tracing::warn;

use crate::i18n::{Texts, texts};
use crate::layouts::{ALL_LANGS, Lang};
use crate::state::AppState;

use super::send_with_retry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Start,
    Help,
    Settings,
    On,
    Off,
    /// Manual translation: the text after the command (may be empty when the
    /// command is used as a reply).
    L(String),
    /// Log tail for the bot owner. Deliberately absent from the public
    /// command menu: users must not know it exists.
    Logs,
}

/// Parse a message text as a slash command addressed to this bot.
/// Returns `None` for non-commands, commands addressed to other bots, and
/// unknown commands.
pub fn parse_command(text: &str, bot_username: Option<&str>) -> Option<Command> {
    let text = text.trim();
    let rest = text.strip_prefix('/')?;
    let mut parts = rest.splitn(2, char::is_whitespace);
    let token = parts.next()?;
    let args = parts.next().unwrap_or("").trim();

    let (name, target) = match token.split_once('@') {
        Some((name, target)) => (name, Some(target)),
        None => (token, None),
    };
    if let (Some(target), Some(me)) = (target, bot_username)
        && !target.eq_ignore_ascii_case(me)
    {
        return None; // команда адресована другому боту
    }

    match name.to_ascii_lowercase().as_str() {
        "start" => Some(Command::Start),
        "help" => Some(Command::Help),
        "settings" | "настройки" => Some(Command::Settings),
        "on" => Some(Command::On),
        "off" => Some(Command::Off),
        "l" => Some(Command::L(args.to_string())),
        "logs" => Some(Command::Logs),
        _ => None,
    }
}

/// Bring the command menu and the profile texts in Telegram up to date with
/// `i18n`, in every language. Telegram shows each user the variant of their
/// app language; English is the variant for everyone else.
pub async fn sync_profile(state: &AppState) {
    let variants = std::iter::once((None, texts(Lang::En)))
        .chain(ALL_LANGS.map(|l| (Some(l.code().to_string()), texts(l))));
    for (code, t) in variants {
        let lang = code.as_deref().unwrap_or("default");
        let commands = SetMyCommandsParams::builder()
            .commands(command_menu(t))
            .maybe_language_code(code.clone())
            .build();
        if let Err(e) =
            send_with_retry("set commands", || state.api.set_my_commands(&commands)).await
        {
            warn!(error = %e, lang, "set_my_commands failed; continuing");
        }
        if let Err(e) = sync_about(state, code.clone(), t).await {
            warn!(error = %e, lang, "profile texts not updated; continuing");
        }
    }
}

/// Profile texts change rarely and Telegram limits how often they may be
/// set, so only the ones that differ are sent.
async fn sync_about(
    state: &AppState,
    code: Option<String>,
    t: &Texts,
) -> Result<(), frankenstein::Error> {
    let get = GetMyDescriptionParams::builder()
        .maybe_language_code(code.clone())
        .build();
    let now = send_with_retry("get description", || state.api.get_my_description(&get)).await?;
    if now.result.description != t.about() {
        let set = SetMyDescriptionParams::builder()
            .description(t.about())
            .maybe_language_code(code.clone())
            .build();
        send_with_retry("set description", || state.api.set_my_description(&set)).await?;
    }
    let get = GetMyShortDescriptionParams::builder()
        .maybe_language_code(code.clone())
        .build();
    let now = send_with_retry("get short description", || {
        state.api.get_my_short_description(&get)
    })
    .await?;
    if now.result.short_description != t.short_about() {
        let set = SetMyShortDescriptionParams::builder()
            .short_description(t.short_about())
            .maybe_language_code(code)
            .build();
        send_with_retry("set short description", || {
            state.api.set_my_short_description(&set)
        })
        .await?;
    }
    Ok(())
}

fn command_menu(t: &Texts) -> Vec<BotCommand> {
    let mk = |command: &str, description: &str, is_ephemeral: bool| BotCommand {
        command: command.to_string(),
        description: description.to_string(),
        is_ephemeral: Some(is_ephemeral),
    };
    vec![
        mk("l", t.cmd_l, true),
        mk("settings", t.cmd_settings, false),
        mk("on", t.cmd_on, false),
        mk("off", t.cmd_off, false),
        mk("help", t.cmd_help, false),
    ]
}

/// Fetch the bot's own @username via `getMe`. Fails on an invalid token -
/// callers treat that as fatal.
pub async fn bot_username(api: &Bot) -> anyhow::Result<Option<String>> {
    let me = api.get_me().await?;
    Ok(me.result.username)
}

/// Whether a `getMe` failure means the token itself is bad (HTTP 401):
/// retrying is pointless, fail fast. Anything else (network blips,
/// Telegram hiccups) is worth retrying with backoff.
pub fn is_invalid_token(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<frankenstein::Error>(),
        Some(frankenstein::Error::Api(resp)) if resp.error_code == 401
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use frankenstein::response::{ErrorResponse, ResponseParameters};

    fn api_error(code: u64) -> anyhow::Error {
        frankenstein::Error::Api(ErrorResponse {
            ok: false,
            description: "error".to_string(),
            error_code: code,
            parameters: Some(ResponseParameters {
                migrate_to_chat_id: None,
                retry_after: None,
            }),
        })
        .into()
    }

    #[test]
    fn invalid_token_means_401_only() {
        assert!(is_invalid_token(&api_error(401)));
        assert!(!is_invalid_token(&api_error(429)));
        assert!(!is_invalid_token(&api_error(500)));
        assert!(!is_invalid_token(&anyhow::anyhow!("boom")));
    }

    #[test]
    fn parses_basic_commands() {
        assert_eq!(parse_command("/start", None), Some(Command::Start));
        assert_eq!(parse_command("/help", None), Some(Command::Help));
        assert_eq!(parse_command("/settings", None), Some(Command::Settings));
        assert_eq!(parse_command("/on", None), Some(Command::On));
        assert_eq!(parse_command("/off", None), Some(Command::Off));
        assert_eq!(parse_command("/SETTINGS", None), Some(Command::Settings));
    }

    #[test]
    fn parses_l_with_arguments() {
        assert_eq!(
            parse_command("/l nt,y", None),
            Some(Command::L("nt,y".into()))
        );
        assert_eq!(
            parse_command("/l    nt,   y  ", None),
            Some(Command::L("nt,   y".into()))
        );
        assert_eq!(parse_command("/l", None), Some(Command::L(String::new())));
        assert_eq!(
            parse_command("/l@keyread_bot z pfvtnbk", Some("keyread_bot")),
            Some(Command::L("z pfvtnbk".into()))
        );
    }

    #[test]
    fn filters_foreign_bots_when_username_known() {
        assert_eq!(parse_command("/start@other_bot", Some("keyread_bot")), None);
        assert_eq!(
            parse_command("/start@KEYREAD_BOT", Some("keyread_bot")),
            Some(Command::Start)
        );
        // Without a known username any target is accepted.
        assert_eq!(
            parse_command("/start@other_bot", None),
            Some(Command::Start)
        );
    }

    #[test]
    fn rejects_non_commands_and_unknown_commands() {
        assert_eq!(parse_command("привет", None), None);
        assert_eq!(parse_command("", None), None);
        assert_eq!(parse_command("/", None), None);
        assert_eq!(parse_command("/unknown", None), None);
    }
}
