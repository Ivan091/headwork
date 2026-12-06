ALTER TABLE backlog_items ADD COLUMN results_read_at TEXT;

UPDATE backlog_items
SET results_read_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE status = 'done' AND (done_on IS NULL OR done_on < date('now', '-3 days', 'localtime'));
