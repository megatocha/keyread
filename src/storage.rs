//! Persistent per-chat settings (SQLite via sqlx, WAL mode).

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;

use crate::layouts::Lang;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSettings {
    pub enabled: bool,
    /// Restricted correction targets; `None` = bot default.
    pub langs: Option<Vec<Lang>>,
    /// Never correct into these languages.
    pub blocked: Vec<Lang>,
    /// Wrong-layout messages are deleted and replaced with the translation.
    pub replace_messages: bool,
    pub corrections: i64,
    /// When the last correction fired in this chat (SQLite `datetime`).
    pub last_correction_at: Option<String>,
}

impl Default for ChatSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            langs: None,
            blocked: Vec::new(),
            replace_messages: true,
            corrections: 0,
            last_correction_at: None,
        }
    }
}

/// Personal settings of one user, edited in the DM and applied to their
/// messages in every chat (subject to per-setting priority).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSettings {
    /// Personal master switch; ANDed with the chat switch.
    pub enabled: bool,
    /// Personal target languages; used where the chat sets none.
    pub langs: Option<Vec<Lang>>,
    /// Personal blocklist; unioned with the chat blocklist.
    pub blocked: Vec<Lang>,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            langs: None,
            blocked: Vec::new(),
        }
    }
}

/// Encode a language selection as sorted CSV (`None` = no restriction).
fn encode_lang_csv(langs: Option<&[Lang]>) -> Option<String> {
    langs.map(|l| {
        let mut codes: Vec<String> = l.iter().map(|x| x.code().to_string()).collect();
        codes.sort();
        codes.join(",")
    })
}

/// Parse a blocklist-style CSV (`None`/empty = nothing blocked).
fn parse_lang_csv(raw: Option<String>) -> anyhow::Result<Vec<Lang>> {
    match raw {
        None => Ok(Vec::new()),
        Some(raw) if raw.is_empty() => Ok(Vec::new()),
        Some(raw) => {
            let parsed: Result<Vec<Lang>, _> = raw.split(',').map(Lang::from_str).collect();
            Ok(parsed?)
        }
    }
}

/// One journaled correction for the per-chat debug view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentCorrection {
    pub name: String,
    pub pair: String,
    pub original: String,
    pub translation: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct Storage {
    pool: SqlitePool,
}

impl Storage {
    pub async fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                tokio::fs::create_dir_all(dir).await?;
            }
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5))
            // Planner statistics refresh on pooled-connection close.
            .optimize_on_close(true, None)
            // Page cache per connection (negative = kilobytes).
            .pragma("cache_size", "-64000")
            // Cap the WAL file; our writes are tiny either way.
            .pragma("journal_size_limit", "32768")
            // Sorts and temp tables (stats ORDER BY) live in RAM.
            .pragma("temp_store", "MEMORY");
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }

    #[allow(clippy::type_complexity)]
    pub async fn chat_settings(&self, chat_id: i64) -> anyhow::Result<ChatSettings> {
        let row: Option<(
            i64,
            Option<String>,
            i64,
            i64,
            Option<String>,
            Option<String>,
        )> = sqlx::query_as(
            "SELECT enabled, langs, corrections, replace_messages, last_correction_at, blocked
              FROM chat_settings WHERE chat_id = ?",
        )
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((enabled, langs, corrections, replace_messages, last_correction_at, blocked)) =
            row
        else {
            return Ok(ChatSettings::default());
        };
        let langs = match langs {
            None => None,
            // An empty CSV is a valid "no target languages" state.
            Some(raw) if raw.is_empty() => Some(Vec::new()),
            Some(raw) => {
                let parsed: Result<Vec<Lang>, _> = raw.split(',').map(Lang::from_str).collect();
                Some(parsed?)
            }
        };
        Ok(ChatSettings {
            enabled: enabled != 0,
            langs,
            blocked: parse_lang_csv(blocked)?,
            replace_messages: replace_messages != 0,
            corrections,
            last_correction_at,
        })
    }

    /// Personal settings of a user; missing row = defaults.
    pub async fn user_settings(&self, user_id: u64) -> anyhow::Result<UserSettings> {
        let row: Option<(i64, Option<String>, Option<String>)> =
            sqlx::query_as("SELECT enabled, langs, blocked FROM user_settings WHERE user_id = ?")
                .bind(user_id as i64)
                .fetch_optional(&self.pool)
                .await?;
        let Some((enabled, langs, blocked)) = row else {
            return Ok(UserSettings::default());
        };
        let langs = match langs {
            None => None,
            Some(raw) if raw.is_empty() => Some(Vec::new()),
            Some(raw) => {
                let parsed: Result<Vec<Lang>, _> = raw.split(',').map(Lang::from_str).collect();
                Some(parsed?)
            }
        };
        Ok(UserSettings {
            enabled: enabled != 0,
            langs,
            blocked: parse_lang_csv(blocked)?,
        })
    }

    /// Store the personal master switch.
    pub async fn set_user_enabled(&self, user_id: u64, enabled: bool) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO user_settings (user_id, enabled) VALUES (?, ?)
             ON CONFLICT(user_id) DO UPDATE SET enabled = excluded.enabled",
        )
        .bind(user_id as i64)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Store the personal language restriction; `None` lifts it.
    pub async fn set_user_langs(&self, user_id: u64, langs: Option<&[Lang]>) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO user_settings (user_id, langs) VALUES (?, ?)
             ON CONFLICT(user_id) DO UPDATE SET langs = excluded.langs",
        )
        .bind(user_id as i64)
        .bind(encode_lang_csv(langs))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Store the personal blocklist.
    pub async fn set_user_blocked(&self, user_id: u64, blocked: &[Lang]) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO user_settings (user_id, blocked) VALUES (?, ?)
             ON CONFLICT(user_id) DO UPDATE SET blocked = excluded.blocked",
        )
        .bind(user_id as i64)
        .bind(encode_lang_csv(Some(blocked)))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Store the per-chat blocklist.
    pub async fn set_blocked(&self, chat_id: i64, blocked: &[Lang]) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO chat_settings (chat_id, blocked) VALUES (?, ?)
             ON CONFLICT(chat_id) DO UPDATE SET blocked = excluded.blocked,
             updated_at = datetime('now')",
        )
        .bind(chat_id)
        .bind(encode_lang_csv(Some(blocked)))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Per-user correction leaderboard of a chat, most frequent first.
    pub async fn user_top(&self, chat_id: i64, limit: i64) -> anyhow::Result<Vec<(String, i64)>> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT name, count FROM chat_user_stats WHERE chat_id = ?
             ORDER BY count DESC, name LIMIT ?",
        )
        .bind(chat_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Count one correction for its author (display name refreshes too).
    pub async fn bump_user(&self, chat_id: i64, user_id: u64, name: &str) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO chat_user_stats (chat_id, user_id, name, count) VALUES (?, ?, ?, 1)
             ON CONFLICT(chat_id, user_id) DO UPDATE SET
             count = count + 1, name = excluded.name",
        )
        .bind(chat_id)
        .bind(user_id as i64)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Per-layout-pair correction counters of a chat, most frequent first.
    pub async fn pair_stats(&self, chat_id: i64) -> anyhow::Result<Vec<(String, i64)>> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT pair, count FROM chat_pair_stats WHERE chat_id = ?
             ORDER BY count DESC, pair",
        )
        .bind(chat_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn set_replace_messages(
        &self,
        chat_id: i64,
        replace_messages: bool,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO chat_settings (chat_id, replace_messages) VALUES (?, ?)
             ON CONFLICT(chat_id) DO UPDATE SET replace_messages = excluded.replace_messages,
             updated_at = datetime('now')",
        )
        .bind(chat_id)
        .bind(replace_messages)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether the user muted the "replacement mode" notification in a chat.
    pub async fn is_replacement_muted(&self, chat_id: i64, user_id: u64) -> bool {
        sqlx::query_scalar::<_, i64>(
            "SELECT EXISTS(SELECT 1 FROM replacement_mutes WHERE chat_id = ? AND user_id = ?)",
        )
        .bind(chat_id)
        .bind(user_id as i64)
        .fetch_one(&self.pool)
        .await
        .map(|c| c != 0)
        .unwrap_or(false)
    }

    pub async fn mute_replacement(&self, chat_id: i64, user_id: u64) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO replacement_mutes (chat_id, user_id) VALUES (?, ?)
             ON CONFLICT(chat_id, user_id) DO NOTHING",
        )
        .bind(chat_id)
        .bind(user_id as i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_enabled(&self, chat_id: i64, enabled: bool) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO chat_settings (chat_id, enabled) VALUES (?, ?)
             ON CONFLICT(chat_id) DO UPDATE SET enabled = excluded.enabled,
             updated_at = datetime('now')",
        )
        .bind(chat_id)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Store the per-chat language restriction; `None` lifts it.
    pub async fn set_langs(&self, chat_id: i64, langs: Option<&[Lang]>) -> anyhow::Result<()> {
        let raw = encode_lang_csv(langs);
        sqlx::query(
            "INSERT INTO chat_settings (chat_id, langs) VALUES (?, ?)
             ON CONFLICT(chat_id) DO UPDATE SET langs = excluded.langs,
             updated_at = datetime('now')",
        )
        .bind(chat_id)
        .bind(raw)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Count one correction in a chat: the total counter, the per-pair
    /// breakdown and the last-correction timestamp.
    pub async fn bump_corrections(&self, chat_id: i64, pair: &str) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO chat_settings (chat_id, corrections, last_correction_at)
             VALUES (?, 1, datetime('now'))
             ON CONFLICT(chat_id) DO UPDATE SET
             corrections = corrections + 1,
             last_correction_at = datetime('now')",
        )
        .bind(chat_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO chat_pair_stats (chat_id, pair, count) VALUES (?, ?, 1)
             ON CONFLICT(chat_id, pair) DO UPDATE SET count = count + 1",
        )
        .bind(chat_id)
        .bind(pair)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Online backup into another file. `VACUUM INTO` works on a live WAL
    /// database and needs no downtime, but refuses to overwrite: the
    /// previous backup is removed first, so every run ends with exactly
    /// one fresh copy. The filename goes in as a quoted literal (bound
    /// parameters are not accepted here); the path comes from the
    /// operator's own config.
    pub async fn backup_to(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                tokio::fs::create_dir_all(dir).await?;
            }
        }
        match tokio::fs::remove_file(path).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let literal = path.to_string_lossy().replace('\'', "''");
        sqlx::query(&format!("VACUUM INTO '{literal}'"))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Health probe for `/healthz`.
    pub async fn ping(&self) -> bool {
        sqlx::query("SELECT 1").execute(&self.pool).await.is_ok()
    }

    /// Journal one correction for the per-chat debug view, keeping the
    /// newest rows per chat. Texts are capped: this is a debugging aid,
    /// not an archive.
    pub async fn log_correction(
        &self,
        chat_id: i64,
        user_id: u64,
        name: &str,
        pair: &str,
        original: &str,
        translation: &str,
    ) -> anyhow::Result<()> {
        const MAX_CHARS: usize = 200;
        const KEEP_PER_CHAT: i64 = 30;
        fn short(s: &str) -> String {
            let mut t: String = s.chars().take(MAX_CHARS).collect();
            if t.len() < s.len() {
                t.push('…');
            }
            t
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO correction_log
             (chat_id, user_id, name, pair, original, translation, created_at)
             VALUES (?, ?, ?, ?, ?, ?, datetime('now'))",
        )
        .bind(chat_id)
        .bind(user_id as i64)
        .bind(name)
        .bind(pair)
        .bind(short(original))
        .bind(short(translation))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM correction_log WHERE chat_id = ? AND id NOT IN (
               SELECT id FROM correction_log WHERE chat_id = ?
               ORDER BY id DESC LIMIT ?
             )",
        )
        .bind(chat_id)
        .bind(chat_id)
        .bind(KEEP_PER_CHAT)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Newest journal rows of a chat, most recent first.
    pub async fn recent_corrections(
        &self,
        chat_id: i64,
        limit: i64,
    ) -> anyhow::Result<Vec<RecentCorrection>> {
        let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
            "SELECT name, pair, original, translation, created_at
             FROM correction_log WHERE chat_id = ?
             ORDER BY id DESC LIMIT ?",
        )
        .bind(chat_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(name, pair, original, translation, created_at)| RecentCorrection {
                    name,
                    pair,
                    original,
                    translation,
                    created_at,
                },
            )
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn tmp_storage() -> Storage {
        let dir = std::env::temp_dir().join(format!(
            "keyread-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        Storage::open(&dir.join("test.db")).await.unwrap()
    }

    #[tokio::test]
    async fn defaults_and_toggles() {
        let st = tmp_storage().await;
        let id = 42;
        assert_eq!(st.chat_settings(id).await.unwrap(), ChatSettings::default());

        st.set_enabled(id, false).await.unwrap();
        st.set_langs(id, Some(&[Lang::Ru, Lang::Uk])).await.unwrap();
        let s = st.chat_settings(id).await.unwrap();
        assert!(!s.enabled);
        assert_eq!(s.langs, Some(vec![Lang::Ru, Lang::Uk]));

        // An explicitly empty selection must round-trip (and must not be
        // confused with the "no restriction" default).
        st.set_langs(id, Some(&[])).await.unwrap();
        assert_eq!(st.chat_settings(id).await.unwrap().langs, Some(vec![]));

        st.set_langs(id, None).await.unwrap();
        assert_eq!(st.chat_settings(id).await.unwrap().langs, None);

        st.bump_corrections(id, "en->ru").await.unwrap();
        st.bump_corrections(id, "en->ru").await.unwrap();
        st.bump_corrections(id, "ru->en").await.unwrap();
        assert_eq!(st.chat_settings(id).await.unwrap().corrections, 3);
        assert!(st
            .chat_settings(id)
            .await
            .unwrap()
            .last_correction_at
            .is_some());
        assert_eq!(
            st.pair_stats(id).await.unwrap(),
            vec![("en->ru".to_string(), 2), ("ru->en".to_string(), 1)]
        );

        // Replacement mode is on by default and toggles per chat.
        assert!(st.chat_settings(id).await.unwrap().replace_messages);
        st.set_replace_messages(id, false).await.unwrap();
        assert!(!st.chat_settings(id).await.unwrap().replace_messages);

        // Toggling replacement on a fresh chat (no row yet) must persist.
        let fresh = 43;
        assert!(st.chat_settings(fresh).await.unwrap().replace_messages);
        st.set_replace_messages(fresh, false).await.unwrap();
        assert!(!st.chat_settings(fresh).await.unwrap().replace_messages);
        st.set_replace_messages(fresh, true).await.unwrap();
        assert!(st.chat_settings(fresh).await.unwrap().replace_messages);

        assert!(st.ping().await);
    }

    #[tokio::test]
    async fn user_leaderboard_counts_and_orders() {
        let st = tmp_storage().await;
        let id = 42;
        assert_eq!(st.user_top(id, 5).await.unwrap(), vec![]);

        st.bump_user(id, 7, "Анна").await.unwrap();
        st.bump_user(id, 7, "Анна").await.unwrap();
        st.bump_user(id, 9, "Борис").await.unwrap();
        assert_eq!(
            st.user_top(id, 5).await.unwrap(),
            vec![("Анна".to_string(), 2), ("Борис".to_string(), 1)]
        );
        // Display name refreshes on every bump; the limit applies.
        st.bump_user(id, 7, "Анна Новая").await.unwrap();
        assert_eq!(
            st.user_top(id, 1).await.unwrap(),
            vec![("Анна Новая".to_string(), 3)]
        );
        // Per chat: another chat stays empty.
        assert_eq!(st.user_top(id + 1, 5).await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn user_settings_crud_and_blocklists() {
        let st = tmp_storage().await;
        let user = 777;
        assert_eq!(
            st.user_settings(user).await.unwrap(),
            UserSettings::default()
        );

        st.set_user_enabled(user, false).await.unwrap();
        st.set_user_langs(user, Some(&[Lang::Uk])).await.unwrap();
        st.set_user_blocked(user, &[Lang::He]).await.unwrap();
        assert_eq!(
            st.user_settings(user).await.unwrap(),
            UserSettings {
                enabled: false,
                langs: Some(vec![Lang::Uk]),
                blocked: vec![Lang::He],
            }
        );

        // Chat blocklist round-trips too.
        let chat = 42;
        assert!(st.chat_settings(chat).await.unwrap().blocked.is_empty());
        st.set_blocked(chat, &[Lang::Uk, Lang::He]).await.unwrap();
        assert_eq!(
            st.chat_settings(chat).await.unwrap().blocked,
            vec![Lang::He, Lang::Uk]
        );
    }

    #[tokio::test]
    async fn connection_tuning_applies() {
        let st = tmp_storage().await;
        let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(journal.to_lowercase(), "wal");
        let cache: i64 = sqlx::query_scalar("PRAGMA cache_size")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(cache, -64000);
        let wal_cap: i64 = sqlx::query_scalar("PRAGMA journal_size_limit")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(wal_cap, 32768);
    }

    #[tokio::test]
    async fn backup_roundtrips_data() {
        let st = tmp_storage().await;
        st.set_enabled(7, false).await.unwrap();
        st.bump_user(7, 100, "Тест").await.unwrap();
        let dst = std::env::temp_dir().join(format!(
            "keyread-backup-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dst = dst.join("backup.db");
        // A junk file at the destination is replaced instead of failing
        // (`VACUUM INTO` refuses to overwrite on its own).
        std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
        std::fs::write(&dst, "junk").unwrap();
        st.backup_to(&dst).await.unwrap();
        let copy = Storage::open(&dst).await.unwrap();
        assert!(!copy.chat_settings(7).await.unwrap().enabled);
        assert_eq!(
            copy.user_top(7, 5).await.unwrap(),
            vec![("Тест".to_string(), 1)]
        );
    }

    #[tokio::test]
    async fn journal_keeps_newest_per_chat() {
        let st = tmp_storage().await;
        let id = 42;
        assert_eq!(st.recent_corrections(id, 5).await.unwrap(), vec![]);
        for i in 0..35 {
            st.log_correction(id, 7, "Анна", "en->ru", &format!("text{i}"), "текст")
                .await
                .unwrap();
        }
        // Bounded at 30 rows, newest first.
        let rows = st.recent_corrections(id, 100).await.unwrap();
        assert_eq!(rows.len(), 30);
        assert_eq!(rows[0].original, "text34");
        assert_eq!(rows[29].original, "text5");
        assert_eq!(rows[0].pair, "en->ru");
        assert!(rows[0].created_at.len() >= 19);
        // Other chats are unaffected.
        assert_eq!(st.recent_corrections(id + 1, 5).await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn replacement_mutes() {
        let st = tmp_storage().await;
        let (chat, user) = (42, 1000);
        assert!(!st.is_replacement_muted(chat, user).await);

        st.mute_replacement(chat, user).await.unwrap();
        assert!(st.is_replacement_muted(chat, user).await);

        // Muting is per user per chat: other chats/users stay unmuted, and
        // re-muting is idempotent.
        st.mute_replacement(chat, user).await.unwrap();
        assert!(!st.is_replacement_muted(chat, user + 1).await);
        assert!(!st.is_replacement_muted(chat + 1, user).await);
    }
}
