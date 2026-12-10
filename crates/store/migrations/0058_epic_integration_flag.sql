ALTER TABLE backlog_items ADD COLUMN integration INTEGER NOT NULL DEFAULT 0 CHECK (integration IN (0, 1));

UPDATE backlog_items SET integration = 1 WHERE id IN (SELECT epic_id FROM epic_branches);
