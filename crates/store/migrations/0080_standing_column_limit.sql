CREATE TABLE column_limits_rebuilt (
    column_key TEXT PRIMARY KEY
        CHECK (column_key IN ('analyze', 'todo', 'in_progress', 'needs_you', 'on_hold', 'paused', 'standing')),
    max INTEGER NOT NULL CHECK (max > 0),
    updated TEXT NOT NULL
);

INSERT INTO column_limits_rebuilt (column_key, max, updated) SELECT column_key, max, updated FROM column_limits;

DROP TABLE column_limits;

ALTER TABLE column_limits_rebuilt RENAME TO column_limits;
