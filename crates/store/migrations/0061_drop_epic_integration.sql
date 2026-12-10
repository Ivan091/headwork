DROP INDEX IF EXISTS task_bases_by_epic;

DROP TABLE IF EXISTS task_bases;

DROP TABLE IF EXISTS epic_branches;

ALTER TABLE backlog_items DROP COLUMN integration;
