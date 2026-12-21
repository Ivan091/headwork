CREATE TABLE pr_comments_new (
    id INTEGER PRIMARY KEY,
    pr_id INTEGER NOT NULL REFERENCES prs(id),
    gh_id TEXT NOT NULL,
    database_id INTEGER,
    kind TEXT NOT NULL CHECK (kind IN ('issue', 'review', 'thread')),
    thread_id TEXT,
    resolved INTEGER NOT NULL DEFAULT 0 CHECK (resolved IN (0, 1)),
    author TEXT NOT NULL,
    body TEXT NOT NULL,
    path TEXT,
    line INTEGER,
    created_at TEXT NOT NULL,
    seen_at TEXT NOT NULL,
    delivered_at TEXT,
    answered_at TEXT,
    own INTEGER NOT NULL DEFAULT 0 CHECK (own IN (0, 1)),
    skipped TEXT CHECK (skipped IN ('own', 'marked', 'bot', 'stranger', 'unaddressed')),
    routed_task INTEGER REFERENCES tasks(id),
    dismissed TEXT CHECK (dismissed IN ('gone', 'resolved', 'user')),
    dismissed_at TEXT,
    edited_at TEXT,
    review_id TEXT,
    UNIQUE (pr_id, gh_id)
);

INSERT INTO pr_comments_new (id, pr_id, gh_id, database_id, kind, thread_id, resolved, author, body, path, line, created_at,
    seen_at, delivered_at, answered_at, own, skipped, routed_task, dismissed, dismissed_at, edited_at)
SELECT id, pr_id, gh_id, database_id, kind, thread_id, resolved, author, body, path, line, created_at,
    seen_at, delivered_at, answered_at, own, skipped, routed_task, dismissed, dismissed_at, ''
FROM pr_comments;

DROP TABLE pr_comments;

ALTER TABLE pr_comments_new RENAME TO pr_comments;

CREATE INDEX pr_comments_by_pr ON pr_comments (pr_id);
