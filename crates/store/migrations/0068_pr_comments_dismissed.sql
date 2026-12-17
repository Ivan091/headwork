ALTER TABLE pr_comments ADD COLUMN dismissed TEXT CHECK (dismissed IN ('gone', 'resolved', 'user'));
ALTER TABLE pr_comments ADD COLUMN dismissed_at TEXT;
