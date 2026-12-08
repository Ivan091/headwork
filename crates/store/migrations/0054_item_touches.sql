ALTER TABLE backlog_items ADD COLUMN touches TEXT CHECK (touches IS NULL OR (json_valid(touches) AND json_type(touches) = 'array'));
