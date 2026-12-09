ALTER TABLE pr_comments ADD COLUMN routed_task INTEGER REFERENCES tasks(id);
