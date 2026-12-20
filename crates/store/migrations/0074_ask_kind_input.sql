CREATE TABLE asks_new (
    id INTEGER PRIMARY KEY,
    task_id INTEGER REFERENCES tasks(id),
    session_id TEXT REFERENCES sessions(id),
    kind TEXT NOT NULL CHECK (kind IN ('question', 'review', 'permission', 'tool', 'input')),
    topic TEXT,
    question TEXT NOT NULL,
    options TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'open', 'answered', 'expired', 'superseded')),
    answer TEXT,
    created_at TEXT NOT NULL,
    notified_at TEXT,
    answered_at TEXT,
    header TEXT
);

INSERT INTO asks_new (id, task_id, session_id, kind, topic, question, options, state, answer, created_at, notified_at, answered_at, header)
SELECT id, task_id, session_id, kind, topic, question, options, state, answer, created_at, notified_at, answered_at, header
FROM asks;

DROP TABLE asks;

ALTER TABLE asks_new RENAME TO asks;
