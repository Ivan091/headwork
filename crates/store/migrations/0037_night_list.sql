ALTER TABLE backlog_items ADD COLUMN night_ok INTEGER NOT NULL DEFAULT 0;
CREATE TABLE night_switch (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    mode TEXT NOT NULL CHECK (mode IN ('on', 'off')),
    until TEXT NOT NULL,
    set_at TEXT NOT NULL
);
