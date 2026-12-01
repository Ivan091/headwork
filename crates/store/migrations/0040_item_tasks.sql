CREATE TABLE item_tasks (
    item_id INTEGER NOT NULL REFERENCES backlog_items(id),
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    role TEXT NOT NULL CHECK (role IN ('analyzer', 'worker', 'reviewer', 'respawn', 'replan')),
    linked_at TEXT NOT NULL,
    PRIMARY KEY (item_id, task_id)
);

CREATE INDEX item_tasks_by_task ON item_tasks (task_id);

CREATE TEMP TABLE item_task_moves AS
SELECT json_extract(e.data, '$.item') AS item,
       json_extract(e.data, '$.task') AS task,
       min(e.id) AS first_id,
       min(e.at) AS first_at,
       max(json_extract(e.data, '$.kind') = 'analyze') AS analyzer,
       max(json_extract(e.data, '$.kind') IN ('respawn', 'relink')) AS respawn
FROM events e
WHERE e.type = 'backlog-moved' AND json_valid(e.data)
  AND json_extract(e.data, '$.item') IN (SELECT id FROM backlog_items)
  AND json_extract(e.data, '$.task') IN (SELECT id FROM tasks)
GROUP BY 1, 2;

INSERT INTO item_tasks (item_id, task_id, role, linked_at)
SELECT m.item, m.task,
       CASE
           WHEN m.analyzer = 1 THEN 'analyzer'
           WHEN m.respawn = 1 THEN 'respawn'
           WHEN row_number() OVER (PARTITION BY m.item, m.analyzer, m.respawn ORDER BY m.first_id) = 1 THEN 'worker'
           ELSE 'respawn'
       END,
       m.first_at
FROM item_task_moves m
ORDER BY m.first_id;

DROP TABLE item_task_moves;

INSERT OR IGNORE INTO item_tasks (item_id, task_id, role, linked_at)
SELECT i.id, i.task_id,
       CASE
           WHEN EXISTS (SELECT 1 FROM item_tasks x WHERE x.item_id = i.id AND x.role IN ('worker', 'respawn', 'replan'))
               THEN 'respawn'
           ELSE 'worker'
       END,
       i.updated_at
FROM backlog_items i
WHERE i.task_id IS NOT NULL;

INSERT OR IGNORE INTO item_tasks (item_id, task_id, role, linked_at)
SELECT json_extract(e.data, '$.item'), json_extract(e.data, '$.task'), 'respawn', e.at
FROM events e
WHERE e.type = 'backlog-respawned' AND json_valid(e.data)
  AND json_extract(e.data, '$.item') IN (SELECT id FROM backlog_items)
  AND json_extract(e.data, '$.task') IN (SELECT id FROM tasks)
ORDER BY e.id;

UPDATE item_tasks
SET role = 'replan'
WHERE role <> 'analyzer'
  AND item_id IN (SELECT child_id FROM epic_replans);

CREATE TABLE item_outputs (
    id INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES backlog_items(id),
    task_id INTEGER REFERENCES tasks(id),
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    url TEXT,
    path TEXT,
    meta TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(meta) AND json_type(meta) = 'object'),
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    superseded_by INTEGER REFERENCES item_outputs(id)
);

CREATE INDEX item_outputs_by_item ON item_outputs (item_id, kind, id);

CREATE TABLE output_exports (
    path TEXT PRIMARY KEY,
    output_id INTEGER NOT NULL REFERENCES item_outputs(id),
    sha256 TEXT NOT NULL,
    written_at TEXT NOT NULL
);
