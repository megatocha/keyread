//! keyread — Telegram bot that detects messages typed in the wrong keyboard
//! layout and replies with the corrected text.

mod bot;
mod config;
mod detection;
mod dictionary;
mod health;
mod layouts;
mod scorer;
mod state;
mod storage;

use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::time::Instant;

use anyhow::Result;
use frankenstein::AsyncTelegramApi;
use tracing::{error, info};

use crate::config::Config;
use crate::detection::{DetectionConfig, Engine};
use crate::state::AppState;
use crate::storage::Storage;

fn main() -> ExitCode {
    let _ = dotenvy::dotenv();

    let log_level = std::env::var("LOG_LEVEL").unwrap_or_else(|_| "info".to_string());
    let log_json = std::env::var("LOG_FORMAT")
        .map(|f| f.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    init_tracing(&log_level, log_json);

    let cfg = match Config::from_env() {
        Ok(cfg) => cfg,
        Err(e) => {
            error!("configuration error: {e:#}");
            return ExitCode::FAILURE;
        }
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            error!("failed to start tokio runtime: {e:#}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cfg)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            error!("fatal: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cfg: Config) -> Result<()> {
    info!(version = env!("CARGO_PKG_VERSION"), "starting keyread");

    let storage = Storage::open(&cfg.db_path).await?;
    info!(path = %cfg.db_path.display(), "database ready");

    let started = Instant::now();
    let engine = Engine::new(
        DetectionConfig {
            threshold_nats: cfg.threshold_nats,
            ..Default::default()
        },
        cfg.enabled_langs.clone(),
    );
    info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        "detection engine ready"
    );

    let api = frankenstein::client_reqwest::Bot::new(&cfg.bot_token);
    // getMe validates the token and gives the bot's @username, which the
    // command parser needs to filter out commands addressed to other bots.
    let bot_username = match api.get_me().await {
        Ok(me) => me.result.username,
        Err(e) => {
            error!("getMe failed (check BOT_TOKEN): {e}");
            return Err(anyhow::anyhow!("getMe failed: invalid bot token?"));
        }
    };
    info!(username = ?bot_username, "bot authorized");

    let state = AppState::new(cfg.clone(), api, bot_username, engine, storage);
    state.metrics.started_at.store(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        Ordering::Relaxed,
    );

    if cfg.health_port != 0 {
        let health_state = state.clone();
        let port = cfg.health_port;
        tokio::spawn(async move {
            health::serve(health_state, port, bot::shutdown_signal()).await;
        });
    }

    bot::run(state).await
}

fn init_tracing(level: &str, json: bool) {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::EnvFilter;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(level));

    if json {
        tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().json())
            .init();
    } else {
        tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer())
            .init();
    }
}
