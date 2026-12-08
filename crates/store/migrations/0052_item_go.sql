ALTER TABLE backlog_items ADD COLUMN go_at TEXT;
UPDATE backlog_items SET go_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE night_ok = 1;
ALTER TABLE backlog_items DROP COLUMN night_ok;
DROP TABLE night_switch;
