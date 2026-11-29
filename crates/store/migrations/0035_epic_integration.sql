CREATE TABLE epic_branches (
    epic_id INTEGER PRIMARY KEY REFERENCES backlog_items(id),
    project TEXT NOT NULL,
    branch TEXT NOT NULL UNIQUE,
    integration_item INTEGER REFERENCES backlog_items(id),
    migration_item INTEGER REFERENCES backlog_items(id),
    created_at TEXT NOT NULL
);

CREATE TABLE task_bases (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
    epic_id INTEGER NOT NULL REFERENCES backlog_items(id),
    base_branch TEXT NOT NULL,
    dep_item INTEGER REFERENCES backlog_items(id),
    adds_migration INTEGER NOT NULL DEFAULT 0,
    notified_base TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX task_bases_by_epic ON task_bases (epic_id);
