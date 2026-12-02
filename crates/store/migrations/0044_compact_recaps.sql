CREATE TABLE recaps_new (
    id INTEGER PRIMARY KEY,
    task_id INTEGER REFERENCES tasks(id),
    session_id TEXT,
    park_id INTEGER REFERENCES parks(id),
    kind TEXT NOT NULL CHECK (kind IN ('session', 'mechanical', 'close', 'interrupted', 'compact')),
    body TEXT NOT NULL,
    created_at TEXT NOT NULL
);
INSERT INTO recaps_new (id, task_id, session_id, park_id, kind, body, created_at)
SELECT id, task_id, session_id, park_id, kind, body, created_at FROM recaps;
DROP TABLE recaps;
ALTER TABLE recaps_new RENAME TO recaps;
CREATE INDEX recaps_task ON recaps(task_id, id);
