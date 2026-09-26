-- Per-chat settings and counters. SQLite, created on first run.
CREATE TABLE IF NOT EXISTS chat_settings (
    chat_id     INTEGER PRIMARY KEY,
    enabled     INTEGER NOT NULL DEFAULT 1,
    langs       TEXT,
    corrections INTEGER NOT NULL DEFAULT 0,
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);
