INSERT INTO events (at, actor, task_id, session_id, type, data)
SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), 'tick', task_id, NULL, 'finding-cleared',
       json_object('rule', rule, 'key', key)
FROM findings
WHERE resolved_at IS NULL
  AND rule IN ('config-stale', 'config-drift', 'epic-migration-second', 'epic-merged-early')
ORDER BY id;

UPDATE findings SET resolved_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE resolved_at IS NULL
  AND rule IN ('config-stale', 'config-drift', 'epic-migration-second', 'epic-merged-early');
