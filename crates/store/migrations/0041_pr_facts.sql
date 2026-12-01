ALTER TABLE prs ADD COLUMN title TEXT;
ALTER TABLE prs ADD COLUMN branch TEXT;
ALTER TABLE prs ADD COLUMN head_sha TEXT;
ALTER TABLE prs ADD COLUMN checks_state TEXT CHECK (checks_state IN ('pending', 'passing', 'failing', 'none'));
ALTER TABLE prs ADD COLUMN checks_url TEXT;
ALTER TABLE prs ADD COLUMN review_state TEXT CHECK (review_state IN ('approved', 'changes_requested', 'review_required', 'none'));
ALTER TABLE prs ADD COLUMN mergeable TEXT CHECK (mergeable IN ('mergeable', 'conflicting', 'unknown'));
ALTER TABLE prs ADD COLUMN merged_at TEXT;
