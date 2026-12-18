CREATE TABLE review_yield (
    review_id INTEGER PRIMARY KEY REFERENCES reviews(id),
    level INTEGER NOT NULL CHECK (level BETWEEN 1 AND 3),
    ci_state TEXT CHECK (ci_state IN ('green', 'red', 'pending', 'none')),
    tokens INTEGER NOT NULL DEFAULT 0,
    important INTEGER NOT NULL DEFAULT 0,
    nit INTEGER NOT NULL DEFAULT 0,
    doubt INTEGER NOT NULL DEFAULT 0,
    fixed_important INTEGER NOT NULL DEFAULT 0,
    ended_at TEXT,
    backfilled INTEGER NOT NULL DEFAULT 0 CHECK (backfilled IN (0, 1))
);

INSERT INTO review_yield (review_id, level, ci_state, tokens, important, nit, doubt, fixed_important, ended_at, backfilled)
SELECT r.id, r.level, NULL,
    COALESCE((
        SELECT SUM(u.input + u.cache_write_5m + u.cache_write_1h + u.output) FROM (
            SELECT task_id, input, cache_write_5m, cache_write_1h, output FROM usage
            UNION ALL
            SELECT task_id, input, cache_write_5m, cache_write_1h, output FROM usage_daily
        ) u WHERE u.task_id = r.part_id
    ), 0),
    (SELECT COUNT(*) FROM review_findings f WHERE f.review_id = r.id AND f.severity = 'important'),
    (SELECT COUNT(*) FROM review_findings f WHERE f.review_id = r.id AND f.severity = 'nit'),
    (SELECT COUNT(*) FROM review_findings f WHERE f.review_id = r.id AND f.severity = 'doubt'),
    (SELECT COUNT(*) FROM review_findings f WHERE f.review_id = r.id AND f.severity = 'important'
        AND f.resolution IN ('fixed', 'fix-accepted')),
    r.finished_at,
    1
FROM reviews r;
