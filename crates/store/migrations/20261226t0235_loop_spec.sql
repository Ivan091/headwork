ALTER TABLE backlog_items ADD COLUMN loop_goal TEXT;
ALTER TABLE backlog_items ADD COLUMN loop_max_cycles INTEGER;
ALTER TABLE backlog_items ADD COLUMN loop_metric TEXT;
ALTER TABLE tasks ADD COLUMN loop_goal TEXT;
ALTER TABLE tasks ADD COLUMN loop_max_cycles INTEGER;
ALTER TABLE tasks ADD COLUMN loop_metric TEXT;
