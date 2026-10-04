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
use tracing::{error, info, warn};

use crate::config::Config;
use crate::detection::{DetectionConfig, Engine};
use crate::state::{AppState, Metrics};
use crate::storage::Storage;

fn main() -> ExitCode {
    let _ = dotenvy::dotenv();

    let log_level = std::env::var("LOG_LEVEL").unwrap_or_else(|_| "info".to_string());
    let log_json = std::env::var("LOG_FORMAT")
        .map(|f| f.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    if let Err(e) = init_tracing(&log_level, log_json) {
        eprintln!("logging init failed: {e:#}");
        return ExitCode::FAILURE;
    }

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

    // Metrics live outside AppState so the health endpoint can serve them
    // while the engine is still building and Telegram is still down.
    // Uptime counts from here, including startup itself.
    let metrics = std::sync::Arc::new(Metrics::default());
    metrics.started_at.store(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        Ordering::Relaxed,
    );

    if cfg.health_port != 0 {
        let health_state = crate::health::HealthDeps {
            storage: storage.clone(),
            metrics: metrics.clone(),
        };
        let port = cfg.health_port;
        tokio::spawn(async move {
            health::serve(health_state, port, bot::shutdown_signal()).await;
        });
    }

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
    // A bad token fails fast; anything else (no network, Telegram down)
    // retries with backoff instead of crash-looping the container.
    let bot_username = {
        let mut wait = std::time::Duration::from_secs(2);
        loop {
            match bot::commands::bot_username(&api).await {
                Ok(username) => break username,
                Err(e) if bot::commands::is_invalid_token(&e) => {
                    error!("getMe failed (check BOT_TOKEN): {e:#}");
                    return Err(anyhow::anyhow!("getMe failed: invalid bot token?"));
                }
                Err(e) => {
                    warn!(
                        error = %e,
                        wait_s = wait.as_secs(),
                        "getMe failed, retrying"
                    );
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(std::time::Duration::from_secs(30));
                }
            }
        }
    };
    info!(username = ?bot_username, "bot authorized");

    let state = AppState::new(cfg.clone(), api, bot_username, engine, storage, metrics);

    if cfg.backup_interval_secs != 0 {
        let backup_storage = state.storage.clone();
        let backup_path = cfg.backup_path.clone();
        let backup_interval = cfg.backup_interval_secs;
        tokio::spawn(async move {
            backup_loop(backup_storage, backup_path, backup_interval).await;
        });
    }

    bot::run(state).await
}

/// Periodic online backup of the database file. The first backup runs
/// immediately, which also fails fast on an unwritable backup path.
async fn backup_loop(storage: Storage, path: std::path::PathBuf, interval_secs: u64) {
    use tokio::time::Duration;
    info!(path = %path.display(), every_s = interval_secs, "backup loop started");
    let mut tick = tokio::time::interval(Duration::from_secs(interval_secs.max(1)));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                match storage.backup_to(&path).await {
                    Ok(()) => info!(path = %path.display(), "database backup written"),
                    Err(e) => error!(error = %e, "database backup failed"),
                }
            }
            _ = bot::shutdown_signal() => {
                info!("backup loop stopped");
                return;
            }
        }
    }
}

fn init_tracing(level: &str, json: bool) -> anyhow::Result<()> {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    // An explicitly set RUST_LOG parses strictly: a typo must fail the
    // start instead of silently falling back to the default level.
    let explicit = std::env::var("RUST_LOG").ok();
    let filter = resolve_filter(explicit, level)?;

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
    Ok(())
}

fn resolve_filter(
    rust_log: Option<String>,
    level: &str,
) -> anyhow::Result<tracing_subscriber::EnvFilter> {
    match rust_log.filter(|s| !s.trim().is_empty()) {
        None => Ok(tracing_subscriber::EnvFilter::new(level)),
        Some(spec) => spec
            .parse()
            .map_err(|e| anyhow::anyhow!("invalid RUST_LOG {spec:?}: {e:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_rust_log_fails_strictly() {
        // Absent or blank: fall back to the configured level.
        assert!(resolve_filter(None, "info").is_ok());
        assert!(resolve_filter(Some("  ".to_string()), "info").is_ok());
        // Present: parsed strictly, typos fail the start.
        assert!(resolve_filter(Some("info".to_string()), "debug").is_ok());
        assert!(resolve_filter(Some("[[[".to_string()), "info").is_err());
    }
}
