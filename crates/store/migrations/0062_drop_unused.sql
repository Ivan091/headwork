DROP TABLE IF EXISTS rules;

ALTER TABLE tasks DROP COLUMN handoff_path;

ALTER TABLE worktrees DROP COLUMN head;

ALTER TABLE worktrees DROP COLUMN dirty_files;

ALTER TABLE parks DROP COLUMN orchestrator_session;

ALTER TABLE sessions DROP COLUMN tool_in_flight;
