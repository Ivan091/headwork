CREATE TABLE loop_cycles (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    item_id INTEGER NOT NULL REFERENCES backlog_items(id),
    n INTEGER NOT NULL CHECK (n > 0),
    started_at TEXT NOT NULL,
    ended_at TEXT,
    pick TEXT NOT NULL,
    why TEXT NOT NULL,
    skipped TEXT,
    outcome TEXT CHECK (outcome IN ('merged', 'failed', 'reverted', 'abandoned')),
    pr_url TEXT,
    metric_value REAL,
    continued_at TEXT,
    UNIQUE (item_id, n),
    CHECK ((ended_at IS NULL) = (outcome IS NULL))
);
