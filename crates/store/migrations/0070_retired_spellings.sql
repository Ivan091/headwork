UPDATE events SET actor = 'user' WHERE actor IN ('orchestrator', 'root');

UPDATE events SET actor = 'worker' WHERE actor = 'child';

UPDATE migrations_applied SET actor = 'user' WHERE actor IN ('orchestrator', 'root');

UPDATE migrations_applied SET actor = 'worker' WHERE actor = 'child';

UPDATE sessions SET role = 'worker' WHERE role IN ('orchestrator', 'root', 'child');

UPDATE events SET data = json_set(data, '$.role', 'worker')
WHERE json_valid(data) AND json_extract(data, '$.role') IN ('orchestrator', 'root', 'child');

UPDATE usage SET role = 'unmanaged' WHERE role = 'orchestrator';

UPDATE usage_daily SET role = 'unmanaged' WHERE role = 'orchestrator';

DROP TABLE IF EXISTS backlog_files;
