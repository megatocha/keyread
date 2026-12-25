//! Bot transport: long-polling loop, update routing, graceful shutdown.
//! Frankenstein is a thin client, so polling and routing are hand-rolled.

pub mod commands;
pub mod handlers;
pub mod settings;

use anyhow::Result;
use frankenstein::AsyncTelegramApi;
use frankenstein::methods::GetUpdatesParams;
use frankenstein::types::AllowedUpdate;
use frankenstein::updates::{Update, UpdateContent};
use tracing::{error, info, warn};

use crate::state::AppState;

const LONG_POLL_TIMEOUT_SECS: u32 = 25;
const ERROR_BACKOFF_SECS: u64 = 5;
const MAX_POLL_BACKOFF_SECS: u64 = 60;

/// Total attempts per Telegram write (sends, edits, deletes).
const MAX_SEND_ATTEMPTS: u32 = 3;
/// Upper bound of a single flood wait: a longer demand would stall the
/// sequential update loop, so we retry earlier and let attempts run out.
const MAX_FLOOD_WAIT_SECS: u64 = 60;

pub async fn run(state: AppState) -> Result<()> {
    // Dozens of small requests; the bot must not wait for them to start working.
    let profile_state = state.clone();
    tokio::spawn(async move { commands::sync_profile(&profile_state).await });
    info!(
        username = ?state.bot_username,
        "long polling started"
    );

    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    let mut offset: Option<i64> = None;
    let mut failures: u32 = 0;
    loop {
        let params = GetUpdatesParams::builder()
            .maybe_offset(offset)
            .timeout(LONG_POLL_TIMEOUT_SECS)
            .allowed_updates(vec![AllowedUpdate::Message, AllowedUpdate::CallbackQuery])
            .build();
        tokio::select! {
            response = state.api.get_updates(&params) => {
                match response {
                    Ok(resp) => {
                        failures = 0;
                        for update in resp.result {
                            offset = Some(update.update_id as i64 + 1);
                            handle_update(&state, update).await;
                        }
                    }
                    Err(e) => {
                        // The offset only advances on success, so a failed
                        // poll loses no updates: the next call re-fetches them.
                        failures = failures.saturating_add(1);
                        let wait = retry_after_secs(&e)
                            .unwrap_or_else(|| poll_backoff_secs(failures));
                        if is_transient(&e) {
                            warn!(error = %e, wait_s = wait, failures, "telegram unavailable, polling again");
                        } else {
                            error!(error = %e, wait_s = wait, failures, "get_updates failed");
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                    }
                }
            }
            _ = &mut shutdown => {
                info!("polling stopped");
                return Ok(());
            }
        }
    }
}

async fn handle_update(state: &AppState, update: Update) {
    match update.content {
        // Via `update` (not `message`): slash commands must be parsed first,
        // otherwise `/settings`, `/l`, `/on` etc. are silently dropped by
        // the message prefilter.
        UpdateContent::Message(msg) => handlers::update(state, &msg).await,
        UpdateContent::CallbackQuery(q) => handlers::callback(state, &q).await,
        _ => {}
    }
}

/// Failures on Telegram's side or in the network, where retrying is the whole
/// remedy: 5xx gateway errors, flood control (429), dropped connections. Auth
/// and conflict errors (401, 409, ...) need an operator and stay at `error`.
fn is_transient(e: &frankenstein::Error) -> bool {
    match e {
        frankenstein::Error::Api(resp) => resp.error_code == 429 || resp.error_code >= 500,
        frankenstein::Error::HttpReqwest(_) => true,
        _ => false,
    }
}

/// Pause after the n-th consecutive failed poll: 5 s, doubling, capped at
/// 60 s. A short outage recovers within one step; a long one stops flooding
/// the log with an error every few seconds.
fn poll_backoff_secs(consecutive_failures: u32) -> u64 {
    let doublings = consecutive_failures.saturating_sub(1).min(4);
    (ERROR_BACKOFF_SECS << doublings).min(MAX_POLL_BACKOFF_SECS)
}

/// If Telegram asked us to back off (HTTP 429), wait exactly as long as it
/// requested.
fn retry_after_secs(e: &frankenstein::Error) -> Option<u64> {
    match e {
        frankenstein::Error::Api(resp) => resp.parameters.as_ref()?.retry_after.map(u64::from),
        _ => None,
    }
}

/// How long to wait before retrying a failed Telegram write: the server's
/// `retry_after` on HTTP 429, a short pause on transient network errors,
/// nothing (fail fast) otherwise.
fn retry_delay(e: &frankenstein::Error) -> Option<std::time::Duration> {
    match e {
        frankenstein::Error::Api(resp) => resp.parameters.as_ref()?.retry_after.map(|secs| {
            std::time::Duration::from_secs(u64::from(secs))
                .min(std::time::Duration::from_secs(MAX_FLOOD_WAIT_SECS))
        }),
        frankenstein::Error::HttpReqwest(e) if e.is_timeout() || e.is_connect() => {
            Some(std::time::Duration::from_secs(2))
        }
        _ => None,
    }
}

/// Run one Telegram write (send, edit, delete) with flood-control retries.
/// Callback answers deliberately bypass this: they are time-sensitive and
/// answering twice has visible effects.
pub(crate) async fn send_with_retry<T, F, Fut>(
    label: &'static str,
    mut op: F,
) -> Result<T, frankenstein::Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, frankenstein::Error>>,
{
    let mut attempt: u32 = 0;
    loop {
        match op().await {
            Ok(value) => return Ok(value),
            Err(e) => {
                attempt += 1;
                match retry_delay(&e) {
                    Some(wait) if attempt < MAX_SEND_ATTEMPTS => {
                        warn!(
                            error = %e,
                            label,
                            wait_s = wait.as_secs(),
                            attempt,
                            "telegram throttled, retrying write"
                        );
                        tokio::time::sleep(wait).await;
                    }
                    _ => return Err(e),
                }
            }
        }
    }
}

/// Resolves on SIGINT (all platforms) or SIGTERM (unix): `docker stop`
/// sends SIGTERM. Also used by the health server for graceful shutdown.
/// Deliberately silent: two components await it, so any log here would
/// print twice; each caller logs its own stop line instead.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("cannot install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = term.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c()
            .await
            .expect("cannot install Ctrl-C handler");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Duration;

    use frankenstein::response::{ErrorResponse, ResponseParameters};

    fn flood(secs: u16) -> frankenstein::Error {
        frankenstein::Error::Api(ErrorResponse {
            ok: false,
            description: "Too Many Requests".to_string(),
            error_code: 429,
            parameters: Some(ResponseParameters {
                migrate_to_chat_id: None,
                retry_after: Some(secs),
            }),
        })
    }

    fn permanent() -> frankenstein::Error {
        frankenstein::Error::Api(ErrorResponse {
            ok: false,
            description: "Bad Request".to_string(),
            error_code: 400,
            parameters: None,
        })
    }

    fn api_error(code: u64) -> frankenstein::Error {
        frankenstein::Error::Api(ErrorResponse {
            ok: false,
            description: "test".to_string(),
            error_code: code,
            parameters: None,
        })
    }

    #[test]
    fn telegram_outages_are_transient_config_errors_are_not() {
        // The daily 502 from getUpdates, gateway errors and flood control.
        assert!(is_transient(&api_error(502)));
        assert!(is_transient(&api_error(503)));
        assert!(is_transient(&api_error(429)));
        // A bad token or a second poller: retrying will not fix them.
        assert!(!is_transient(&api_error(401)));
        assert!(!is_transient(&api_error(409)));
    }

    #[test]
    fn poll_backoff_doubles_then_caps() {
        assert_eq!(poll_backoff_secs(1), 5);
        assert_eq!(poll_backoff_secs(2), 10);
        assert_eq!(poll_backoff_secs(3), 20);
        assert_eq!(poll_backoff_secs(4), 40);
        assert_eq!(poll_backoff_secs(5), 60);
        assert_eq!(poll_backoff_secs(u32::MAX), 60);
    }

    #[test]
    fn retry_delay_values() {
        assert_eq!(retry_delay(&flood(5)), Some(Duration::from_secs(5)));
        // Server demands are capped so one flood cannot stall the loop.
        assert_eq!(retry_delay(&flood(5000)), Some(Duration::from_secs(60)));
        assert_eq!(retry_delay(&permanent()), None);
    }

    #[tokio::test]
    async fn retries_flood_then_succeeds() {
        let attempts = Cell::new(0u32);
        let out = send_with_retry("test", || async {
            attempts.set(attempts.get() + 1);
            if attempts.get() < 3 {
                Err::<u32, _>(flood(0))
            } else {
                Ok(7u32)
            }
        })
        .await;
        assert_eq!(out.unwrap(), 7);
        assert_eq!(attempts.get(), 3);
    }

    #[tokio::test]
    async fn gives_up_after_max_attempts() {
        let attempts = Cell::new(0u32);
        let out = send_with_retry("test", || async {
            attempts.set(attempts.get() + 1);
            Err::<u32, _>(flood(0))
        })
        .await;
        assert!(out.is_err());
        assert_eq!(attempts.get(), MAX_SEND_ATTEMPTS);
    }

    #[tokio::test]
    async fn permanent_errors_fail_fast() {
        let attempts = Cell::new(0u32);
        let out = send_with_retry("test", || async {
            attempts.set(attempts.get() + 1);
            Err::<u32, _>(permanent())
        })
        .await;
        assert!(out.is_err());
        assert_eq!(attempts.get(), 1);
    }
}
