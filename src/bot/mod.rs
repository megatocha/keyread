//! Bot wiring: dispatcher, long polling, graceful shutdown.

pub mod handlers;
pub mod settings;

use std::sync::Arc;

use anyhow::Result;
use teloxide::adaptors::throttle::Limits;
use teloxide::adaptors::Throttle;
use teloxide::dispatching::Dispatcher;
use teloxide::error_handlers::LoggingErrorHandler;
use teloxide::prelude::*;
use teloxide::update_listeners::polling_default;
use teloxide::utils::command::BotCommands;
use tracing::warn;

use crate::state::AppState;

/// Bot type shared by the dispatcher and handlers.
pub type ThrottledBot = Arc<Throttle<Bot>>;

pub async fn run(state: AppState) -> Result<()> {
    let bot: ThrottledBot = Arc::new(Throttle::new_spawn(
        state.raw_bot.clone(),
        Limits::default(),
    ));

    if let Err(e) = bot.set_my_commands(handlers::Command::bot_commands()).await {
        warn!(error = %e, "set_my_commands failed; continuing");
    }

    let handler = dptree::entry()
        .branch(
            Update::filter_message()
                .filter_command::<handlers::Command>()
                .endpoint(handlers::command),
        )
        .branch(Update::filter_callback_query().endpoint(callback_route))
        .branch(Update::filter_message().endpoint(handlers::message));

    let mut dispatcher = Dispatcher::builder(bot.clone(), handler)
        .dependencies(dptree::deps![state])
        .build();

    let shutdown_token = dispatcher.shutdown_token();
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_token.shutdown();
    });

    let listener = polling_default(bot).await;
    // `try_` variant turns a fatal listener error (e.g. an invalid token)
    // into a normal error exit instead of a panic.
    dispatcher
        .try_dispatch_with_listener(
            listener,
            LoggingErrorHandler::with_custom_text("long polling listener error"),
        )
        .await?;
    Ok(())
}

/// Route callback queries: settings menu buttons vs. the mute button on
/// replacement-mode notifications.
async fn callback_route(
    bot: ThrottledBot,
    state: AppState,
    q: CallbackQuery,
) -> ResponseResult<()> {
    match q.data.as_deref() {
        Some(data) if data.starts_with("mute:") => {
            handlers::mute_replacement_callback(bot, state, q).await
        }
        _ => settings::settings_callback(bot, state, q).await,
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
