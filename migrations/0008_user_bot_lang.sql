-- Interface language picked by the user; NULL = the language of their Telegram.
ALTER TABLE user_settings ADD COLUMN bot_lang TEXT;
