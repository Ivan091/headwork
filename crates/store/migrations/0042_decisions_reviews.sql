ALTER TABLE reviews ADD COLUMN summary TEXT NOT NULL DEFAULT '';
ALTER TABLE reviews ADD COLUMN outcome TEXT CHECK (outcome IS NULL OR outcome IN ('approved', 'fixed', 'user_kept', 'dropped', 'failed'));

UPDATE reviews SET outcome = CASE
    WHEN state = 'failed' THEN 'failed'
    WHEN state = 'cancelled' THEN 'dropped'
    WHEN EXISTS (SELECT 1 FROM review_findings f WHERE f.review_id = reviews.id AND f.resolution = 'user-kept') THEN 'user_kept'
    WHEN EXISTS (SELECT 1 FROM review_findings f WHERE f.review_id = reviews.id AND f.resolution IN ('fixed', 'fix-accepted')) THEN 'fixed'
    ELSE 'approved'
END
WHERE state IN ('done', 'cancelled', 'failed');

INSERT INTO item_outputs (item_id, task_id, kind, title, body, meta, created_by, created_at)
SELECT CASE (SELECT count(*) FROM backlog_items i WHERE i.task_id = a.task_id)
           WHEN 1 THEN (SELECT i.id FROM backlog_items i WHERE i.task_id = a.task_id)
           WHEN 0 THEN (SELECT l.item_id FROM item_tasks l WHERE l.task_id = a.task_id GROUP BY l.task_id HAVING count(*) = 1)
       END,
       a.task_id,
       'decision',
       substr(replace(replace(a.question, char(13), ' '), char(10), ' '), 1, 200),
       a.question || char(10) || char(10) || 'Options:' || char(10) ||
           COALESCE((SELECT group_concat('- ' || j.value, char(10)) FROM json_each(a.options) j), '') ||
           char(10) || char(10) || 'Answer: ' || a.answer,
       json_object('ask', a.id, 'kind', a.kind, 'topic', a.topic, 'options', json(a.options), 'answer', a.answer,
                   'channel', CASE WHEN a.session_id IS NULL THEN 'tick' ELSE 'dialog' END, 'answered_at', a.answered_at),
       'backfill',
       COALESCE(a.answered_at, a.created_at)
FROM asks a
WHERE a.state = 'answered' AND a.answer IS NOT NULL AND a.task_id IS NOT NULL
  AND a.kind IN ('question', 'review') AND a.answer NOT LIKE 'headwork:%'
  AND json_valid(a.options) AND json_type(a.options) = 'array'
  AND CASE (SELECT count(*) FROM backlog_items i WHERE i.task_id = a.task_id)
           WHEN 1 THEN (SELECT i.id FROM backlog_items i WHERE i.task_id = a.task_id)
           WHEN 0 THEN (SELECT l.item_id FROM item_tasks l WHERE l.task_id = a.task_id GROUP BY l.task_id HAVING count(*) = 1)
       END IS NOT NULL
ORDER BY a.id;
