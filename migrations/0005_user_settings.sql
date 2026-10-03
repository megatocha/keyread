-- Per-chat language blocklist: corrections into these languages never fire.
ALTER TABLE chat_settings ADD COLUMN blocked TEXT NOT NULL DEFAULT '';

-- Per-user personal settings, edited from the DM with the bot and applied
-- to that user's messages in every chat (subject to per-setting priority).
CREATE TABLE IF NOT EXISTS user_settings (
    user_id INTEGER PRIMARY KEY,
    enabled INTEGER NOT NULL DEFAULT 1,
    langs   TEXT,
    blocked TEXT NOT NULL DEFAULT ''
);
