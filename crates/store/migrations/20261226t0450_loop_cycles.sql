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
    stop_reason TEXT,
    stop_note TEXT,
    goal_wanted_at TEXT,
    continued_at TEXT,
    new_goal TEXT,
    UNIQUE (item_id, n),
    CHECK ((ended_at IS NULL) = (outcome IS NULL)),
    CHECK ((stop_reason IS NULL) = (stop_note IS NULL))
);

ALTER TABLE prs ADD COLUMN lost_at TEXT;
ALTER TABLE prs ADD COLUMN lost_note TEXT;
ALTER TABLE prs ADD COLUMN lost_question TEXT;
ALTER TABLE prs ADD COLUMN written_off_at TEXT;
