//! Environment-driven configuration with validation.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{bail, Context, Result};

use crate::layouts::{Lang, ALL_LANGS};

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Telegram bot token from @BotFather.
    pub bot_token: String,
    /// SQLite database file (chat settings). Parent dirs are created.
    pub db_path: PathBuf,
    /// Languages accepted as correction targets by default.
    pub enabled_langs: Vec<Lang>,
    /// Reply text template; must contain the `{translation}` placeholder.
    pub reply_template: String,
    /// Confidence threshold Δ in nats (see `detection::DetectionConfig`).
    pub threshold_nats: f64,
    /// Port for the health/metrics HTTP server; 0 disables the server.
    pub health_port: u16,
    /// Where to write periodic online backups (`VACUUM INTO`); defaults to
    /// `<db>-backup.db` next to the database file.
    pub backup_path: PathBuf,
    /// Seconds between backups; 0 disables them.
    pub backup_interval_secs: u64,
}

impl Config {
    /// Parse configuration from the process environment (with .env support).
    pub fn from_env() -> Result<Self> {
        Self::parse(|name| std::env::var(name).ok())
    }

    /// Parse configuration from a variable lookup function.
    fn parse(env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |name: &str| -> Option<String> {
            env(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };

        let bot_token = get("BOT_TOKEN")
            .ok_or_else(|| anyhow::anyhow!("environment variable BOT_TOKEN is required"))?;

        let db_path = PathBuf::from(get("DB_PATH").unwrap_or_else(|| "data/keyread.db".into()));

        let enabled_langs =
            match get("ENABLED_LANGS") {
                Some(raw) => {
                    let mut langs = Vec::new();
                    for part in raw.split(',') {
                        let part = part.trim();
                        if part.is_empty() {
                            continue;
                        }
                        langs.push(Lang::from_str(part).with_context(|| {
                            format!("invalid language {part:?} in ENABLED_LANGS")
                        })?);
                    }
                    if langs.is_empty() {
                        bail!("ENABLED_LANGS must contain at least one language");
                    }
                    langs.sort();
                    langs.dedup();
                    langs
                }
                None => ALL_LANGS.to_vec(),
            };

        let reply_template = get("REPLY_TEMPLATE").unwrap_or_else(|| "🔄 {translation}".into());
        if !reply_template.contains("{translation}") {
            bail!("REPLY_TEMPLATE must contain the {{translation}} placeholder");
        }

        let threshold_nats: f64 = get("CONFIDENCE_THRESHOLD")
            .unwrap_or_else(|| "1.0".into())
            .parse()
            .context("CONFIDENCE_THRESHOLD must be a number")?;
        if !threshold_nats.is_finite() || threshold_nats < 0.0 {
            bail!("CONFIDENCE_THRESHOLD must be a non-negative number");
        }

        let health_port: u16 = get("HEALTH_PORT")
            .unwrap_or_else(|| "8080".into())
            .parse()
            .context("HEALTH_PORT must be a port number")?;

        let backup_path = match get("BACKUP_PATH") {
            Some(raw) => PathBuf::from(raw),
            None => default_backup_path(&db_path),
        };
        let backup_interval_secs: u64 = get("BACKUP_INTERVAL_SECS")
            .unwrap_or_else(|| "86400".into())
            .parse()
            .context("BACKUP_INTERVAL_SECS must be a non-negative number of seconds")?;

        Ok(Self {
            bot_token,
            db_path,
            enabled_langs,
            reply_template,
            threshold_nats,
            health_port,
            backup_path,
            backup_interval_secs,
        })
    }
}

/// `<stem>-backup.<ext>` next to the database file.
fn default_backup_path(db: &Path) -> PathBuf {
    let name = db
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "keyread.db".into());
    let backup_name = match name.rsplit_once('.') {
        Some((stem, ext)) => format!("{stem}-backup.{ext}"),
        None => format!("{name}-backup"),
    };
    db.with_file_name(backup_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn requires_bot_token() {
        assert!(Config::parse(|_| None).is_err());
        assert!(Config::parse(vars(&[("BOT_TOKEN", "  ")])).is_err());
    }

    #[test]
    fn defaults_are_sane() {
        let cfg = Config::parse(vars(&[("BOT_TOKEN", "t")])).unwrap();
        assert_eq!(cfg.enabled_langs, ALL_LANGS.to_vec());
        assert_eq!(cfg.reply_template, "🔄 {translation}");
        assert_eq!(cfg.threshold_nats, 1.0);
        assert_eq!(cfg.health_port, 8080);
        assert_eq!(cfg.backup_interval_secs, 86400);
        assert_eq!(cfg.backup_path, PathBuf::from("data/keyread-backup.db"));
    }

    #[test]
    fn rejects_bad_lang_and_template() {
        assert!(Config::parse(vars(&[("BOT_TOKEN", "t"), ("ENABLED_LANGS", "ru, xx")])).is_err());
        assert!(Config::parse(vars(&[
            ("BOT_TOKEN", "t"),
            ("REPLY_TEMPLATE", "no placeholder")
        ]))
        .is_err());
        assert!(
            Config::parse(vars(&[("BOT_TOKEN", "t"), ("CONFIDENCE_THRESHOLD", "-1")])).is_err()
        );
        assert!(
            Config::parse(vars(&[("BOT_TOKEN", "t"), ("CONFIDENCE_THRESHOLD", "nan")])).is_err()
        );
    }

    #[test]
    fn accepts_lang_subset() {
        let cfg =
            Config::parse(vars(&[("BOT_TOKEN", "t"), ("ENABLED_LANGS", "ru, uk, ru")])).unwrap();
        assert_eq!(cfg.enabled_langs, vec![Lang::Ru, Lang::Uk]);
    }
}
