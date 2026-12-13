INSERT INTO column_limits (column_key, max, updated)
SELECT 'needs_you', 5, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE NOT EXISTS (SELECT 1 FROM column_limits WHERE column_key = 'needs_you');

CREATE TABLE wip_full (
    column_key TEXT PRIMARY KEY CHECK (column_key IN ('in_progress', 'needs_you')),
    since TEXT NOT NULL
);
