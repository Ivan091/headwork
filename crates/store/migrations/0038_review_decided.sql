CREATE TABLE review_findings_keep AS SELECT * FROM review_findings;
DROP TABLE review_findings;
CREATE TABLE review_findings (
    id INTEGER PRIMARY KEY,
    review_id INTEGER NOT NULL REFERENCES reviews(id),
    round INTEGER NOT NULL,
    node TEXT NOT NULL,
    file TEXT,
    line INTEGER,
    severity TEXT NOT NULL CHECK (severity IN ('important', 'nit', 'doubt')),
    summary TEXT NOT NULL,
    scenario TEXT NOT NULL,
    verdict TEXT CHECK (verdict IN ('confirmed', 'plausible', 'rejected')),
    resolution TEXT CHECK (resolution IN (
        'open', 'fixed', 'fix-accepted', 'disputed', 'dispute-accepted', 'fix-rejected', 'asked', 'user-kept', 'user-dropped',
        'reviewer-kept', 'cited-accepted'
    )),
    note TEXT,
    argued INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX review_findings_review ON review_findings(review_id, round);
INSERT INTO review_findings SELECT * FROM review_findings_keep;
DROP TABLE review_findings_keep;
