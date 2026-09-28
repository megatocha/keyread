-- Per-chat per-layout-pair correction counters for the stats view.
CREATE TABLE IF NOT EXISTS chat_pair_stats (
    chat_id INTEGER NOT NULL,
    pair    TEXT NOT NULL,
    count   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (chat_id, pair)
);

ALTER TABLE chat_settings ADD COLUMN last_correction_at TEXT;
