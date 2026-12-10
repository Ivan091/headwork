ALTER TABLE machine ADD COLUMN dispatch_paused_at TEXT;
ALTER TABLE machine ADD COLUMN dispatch_paused_by TEXT;
ALTER TABLE machine ADD COLUMN dispatch_pause_note TEXT;
ALTER TABLE tasks ADD COLUMN dispatch_override INTEGER NOT NULL DEFAULT 0;
