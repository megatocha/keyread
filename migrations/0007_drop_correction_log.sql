-- The per-chat correction journal is gone: its contents were visible to
-- chat administrators via /settings, but that audience must not see
-- which messages were corrected. Debugging stays in the server logs
-- and the admin-only /logs command reading the log file.
DROP TABLE IF EXISTS correction_log;
