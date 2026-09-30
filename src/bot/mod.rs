//! Bot transport: long-polling loop, update routing, graceful shutdown.
//! Frankenstein is a thin client, so polling and routing are hand-rolled.

pub mod commands;
pub mod handlers;
pub mod settings;

use anyhow::Result;
use frankenstein::methods::GetUpdatesParams;
use frankenstein::types::AllowedUpdate;
use frankenstein::updates::{Update, UpdateContent};
use frankenstein::AsyncTelegramApi;
use tracing::{error, info};

use crate::state::AppState;

const LONG_POLL_TIMEOUT_SECS: u32 = 25;
const ERROR_BACKOFF_SECS: u64 = 5;

pub async fn run(state: AppState) -> Result<()> {
    commands::set_my_commands(&state).await;
    info!(
        username = ?state.bot_username,
        "long polling started"
    );

    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    let mut offset: Option<i64> = None;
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
                        for update in resp.result {
                            offset = Some(update.update_id as i64 + 1);
                            handle_update(&state, update).await;
                        }
                    }
                    Err(e) => {
                        let wait = retry_after_secs(&e).unwrap_or(ERROR_BACKOFF_SECS);
                        error!(error = %e, wait_s = wait, "get_updates failed");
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

/// If Telegram asked us to back off (HTTP 429), wait exactly as long as it
/// requested.
fn retry_after_secs(e: &frankenstein::Error) -> Option<u64> {
    match e {
        frankenstein::Error::Api(resp) => resp.parameters.as_ref()?.retry_after.map(u64::from),
        _ => None,
    }
}

/// Resolves on SIGINT (all platforms) or SIGTERM (unix) — `docker stop`
/// sends SIGTERM. Also used by the health server for graceful shutdown.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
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
    tracing::info!("shutdown signal received");
}
