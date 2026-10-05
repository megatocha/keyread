-- Recent corrections journal for per-chat debugging ("what fired, when").
-- Bounded per chat; old rows are pruned on every insert.
CREATE TABLE IF NOT EXISTS correction_log (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    chat_id     INTEGER NOT NULL,
    user_id     INTEGER NOT NULL,
    name        TEXT NOT NULL DEFAULT '',
    pair        TEXT NOT NULL DEFAULT '',
    original    TEXT NOT NULL DEFAULT '',
    translation TEXT NOT NULL DEFAULT '',
    created_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_correction_log_chat
    ON correction_log (chat_id, id DESC);
