CREATE TABLE review_nodes_keep AS SELECT * FROM review_nodes;
CREATE TABLE review_findings_keep AS SELECT * FROM review_findings;
DELETE FROM review_nodes;
DELETE FROM review_findings;
CREATE TABLE reviews_new (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    part_id INTEGER REFERENCES tasks(id),
    flow TEXT NOT NULL,
    level INTEGER NOT NULL CHECK (level BETWEEN 1 AND 3),
    focus TEXT NOT NULL DEFAULT '',
    base_sha TEXT,
    head_sha TEXT,
    round INTEGER NOT NULL DEFAULT 1,
    state TEXT NOT NULL CHECK (state IN ('requested', 'running', 'delivered', 'rechecking', 'asking', 'done', 'cancelled', 'failed')),
    requested_at TEXT NOT NULL,
    finished_at TEXT,
    reviewed_sha TEXT,
    round_base_sha TEXT,
    late_commits INTEGER NOT NULL DEFAULT 0,
    respawns INTEGER NOT NULL DEFAULT 0
);
INSERT INTO reviews_new (
    id, task_id, part_id, flow, level, focus, base_sha, head_sha, round, state, requested_at, finished_at,
    reviewed_sha, round_base_sha, late_commits
)
SELECT
    id, task_id, part_id, flow, level, focus, base_sha, head_sha, round, state, requested_at, finished_at,
    reviewed_sha, round_base_sha, late_commits
FROM reviews;
DROP TABLE reviews;
ALTER TABLE reviews_new RENAME TO reviews;
CREATE INDEX reviews_task ON reviews(task_id);
CREATE INDEX reviews_part ON reviews(part_id);
INSERT INTO review_nodes SELECT * FROM review_nodes_keep;
INSERT INTO review_findings SELECT * FROM review_findings_keep;
DROP TABLE review_nodes_keep;
DROP TABLE review_findings_keep;
