CREATE TABLE backlog_items_new (
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    section TEXT,
    text TEXT NOT NULL,
    notes TEXT,
    status TEXT NOT NULL CHECK (status IN ('backlog', 'in_progress', 'blocked', 'done', 'cancelled')),
    blocked_reason TEXT CHECK (blocked_reason IN ('depends', 'task_lost', 'partial', 'decision', 'event', 'dep_cancelled',
                                                  'paused', 'dep_paused')),
    blocked_note TEXT,
    status_before_block TEXT CHECK (status_before_block IN ('backlog', 'in_progress')),
    owner TEXT NOT NULL CHECK (owner IN ('user', 'agent')),
    added TEXT,
    not_before TEXT,
    due TEXT,
    done_on TEXT,
    done_note TEXT,
    task_id INTEGER REFERENCES tasks(id),
    position INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'item' CHECK (kind IN ('item', 'epic')),
    parent_id INTEGER REFERENCES backlog_items(id),
    brief TEXT,
    task_kind TEXT,
    model TEXT,
    review INTEGER CHECK (review BETWEEN 0 AND 3),
    respawns INTEGER NOT NULL DEFAULT 0,
    night_ok INTEGER NOT NULL DEFAULT 0,
    title TEXT NOT NULL DEFAULT '',
    merge TEXT,
    close TEXT,
    effort TEXT,
    CHECK ((status = 'blocked') = (blocked_reason IS NOT NULL)),
    CHECK ((status = 'blocked') = (status_before_block IS NOT NULL))
);

INSERT INTO backlog_items_new (id, project, section, text, notes, status, blocked_reason, blocked_note, status_before_block,
                               owner, added, not_before, due, done_on, done_note, task_id, position, created_at, updated_at,
                               kind, parent_id, brief, task_kind, model, review, respawns, night_ok, title, merge, close,
                               effort)
SELECT id, project, section, text, notes, status, blocked_reason, blocked_note, status_before_block, owner, added, not_before,
       due, done_on, done_note, task_id, position, created_at, updated_at, kind, parent_id, brief, task_kind, model, review,
       respawns, night_ok, title, merge, close, effort
FROM backlog_items;

DROP TABLE backlog_items;

ALTER TABLE backlog_items_new RENAME TO backlog_items;

CREATE INDEX backlog_items_by_task ON backlog_items (task_id);

CREATE INDEX backlog_items_by_parent ON backlog_items (parent_id);
