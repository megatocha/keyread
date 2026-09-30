//! Shared application state and runtime metrics.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use frankenstein::client_reqwest::Bot;

use crate::config::Config;
use crate::detection::Engine;
use crate::storage::Storage;

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
    pub cfg: Config,
    /// Telegram API client (frankenstein, Bot API 10.3).
    pub api: Bot,
    /// The bot's own @username, from `getMe` — used to filter out commands
    /// addressed to other bots ("/cmd@other_bot").
    pub bot_username: Option<String>,
    pub engine: Engine,
    pub storage: Storage,
    pub metrics: Metrics,
}

impl AppState {
    pub fn new(
        cfg: Config,
        api: Bot,
        bot_username: Option<String>,
        engine: Engine,
        storage: Storage,
    ) -> Self {
        Self(Arc::new(Inner {
            cfg,
            api,
            bot_username,
            engine,
            storage,
            metrics: Metrics::default(),
        }))
    }

    pub fn metrics(&self) -> &Metrics {
        &self.0.metrics
    }
}

impl std::ops::Deref for AppState {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.0
    }
}

/// Process-wide counters exposed via `/metrics` in Prometheus text format.
#[derive(Default)]
pub struct Metrics {
    pub messages_seen: AtomicU64,
    pub messages_analyzed: AtomicU64,
    pub corrections_sent: AtomicU64,
    pub send_errors: AtomicU64,
    pub commands: AtomicU64,
    pub started_at: AtomicU64,
    /// Corrections per layout pair, `"<active>-><intended>"`.
    pairs: Mutex<Vec<(String, AtomicU64)>>,
}

impl Metrics {
    pub fn note_correction_pair(&self, pair: &str) {
        let mut guard = self.pairs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, c)) = guard.iter().find(|(k, _)| k == pair) {
            c.fetch_add(1, Ordering::Relaxed);
            return;
        }
        guard.push((pair.to_string(), AtomicU64::new(1)));
    }

    pub fn render(&self) -> String {
        let c = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let mut out = String::with_capacity(1024);
        let push = |out: &mut String, name: &str, help: &str, value: String| {
            out.push_str(&format!(
                "# HELP {name} {help}\n# TYPE {name} counter\n{name} {value}\n"
            ));
        };
        push(
            &mut out,
            "keyread_messages_seen_total",
            "Messages received from Telegram.",
            c(&self.messages_seen).to_string(),
        );
        push(
            &mut out,
            "keyread_messages_analyzed_total",
            "Text messages analyzed by the engine.",
            c(&self.messages_analyzed).to_string(),
        );
        push(
            &mut out,
            "keyread_corrections_total",
            "Layout-slip corrections sent.",
            c(&self.corrections_sent).to_string(),
        );
        push(
            &mut out,
            "keyread_send_errors_total",
            "Failed Telegram API sends.",
            c(&self.send_errors).to_string(),
        );
        push(
            &mut out,
            "keyread_commands_total",
            "Bot commands handled.",
            c(&self.commands).to_string(),
        );
        if self.started_at.load(Ordering::Relaxed) > 0 {
            let uptime = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
                .saturating_sub(c(&self.started_at));
            out.push_str(&format!(
                "# HELP keyread_uptime_seconds Process uptime.\n# TYPE keyread_uptime_seconds gauge\nkeyread_uptime_seconds {uptime}\n"
            ));
        }
        let guard = self.pairs.lock().unwrap_or_else(|e| e.into_inner());
        out.push_str("# HELP keyread_corrections_pair_total Corrections per layout pair.\n# TYPE keyread_corrections_pair_total counter\n");
        for (pair, count) in guard.iter() {
            out.push_str(&format!(
                "keyread_corrections_pair_total{{pair=\"{pair}\"}} {}\n",
                count.load(Ordering::Relaxed)
            ));
        }
        out
    }
}
