ALTER TABLE backlog_deps ADD COLUMN needs TEXT NOT NULL DEFAULT 'merged' CHECK (needs IN ('merged', 'installed'));

ALTER TABLE backlog_deps ADD COLUMN installed_at TEXT;

ALTER TABLE backlog_deps ADD COLUMN merge_commit TEXT;

ALTER TABLE backlog_deps ADD COLUMN checked_for TEXT;
