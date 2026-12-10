CREATE TABLE pr_comments (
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
    skipped TEXT CHECK (skipped IN ('own', 'marked', 'bot', 'stranger')),
    UNIQUE (pr_id, gh_id)
);

CREATE INDEX pr_comments_by_pr ON pr_comments (pr_id);

ALTER TABLE machine ADD COLUMN gh_login TEXT;

ALTER TABLE pr_comments ADD COLUMN routed_task INTEGER REFERENCES tasks(id);
