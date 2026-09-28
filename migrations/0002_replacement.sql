-- Replacement mode: the bot deletes the wrong-layout message and posts the
-- translation instead (on by default). Users can mute the private
-- notification about it per chat.
ALTER TABLE chat_settings
    ADD COLUMN replace_messages INTEGER NOT NULL DEFAULT 1;

CREATE TABLE IF NOT EXISTS replacement_mutes (
    chat_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    PRIMARY KEY (chat_id, user_id)
);
