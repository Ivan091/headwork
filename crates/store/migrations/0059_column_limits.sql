CREATE TABLE column_limits (
    column_key TEXT PRIMARY KEY CHECK (column_key IN ('analyze', 'todo', 'in_progress', 'needs_you', 'on_hold', 'paused')),
    max INTEGER NOT NULL CHECK (max > 0),
    updated TEXT NOT NULL
);

INSERT INTO column_limits (column_key, max, updated) VALUES ('in_progress', 5, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));
