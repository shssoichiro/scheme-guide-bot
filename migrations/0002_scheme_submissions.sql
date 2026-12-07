ALTER TABLE league_settings ADD COLUMN approval_threshold INTEGER NOT NULL DEFAULT 1
    CHECK (typeof(approval_threshold) = 'integer' AND approval_threshold > 0);

CREATE TABLE scheme_submissions (
    submission_id INTEGER PRIMARY KEY,
    assignment_id INTEGER NOT NULL REFERENCES team_assignments(assignment_id),
    upload_interaction_id TEXT NOT NULL UNIQUE,
    submitted_at INTEGER NOT NULL DEFAULT (unixepoch()),
    approval_threshold INTEGER NOT NULL CHECK (typeof(approval_threshold) = 'integer' AND approval_threshold > 0),
    status TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'superseded', 'assignment_ended', 'rejected')),
    decision_at INTEGER,
    image_format TEXT,
    image_bytes BLOB,
    CHECK ((status = 'pending' AND decision_at IS NULL) OR (status != 'pending' AND decision_at IS NOT NULL)),
    CHECK ((status IN ('pending', 'approved') AND image_format IS NOT NULL AND image_format IN ('png', 'jpeg')
             AND image_bytes IS NOT NULL AND typeof(image_bytes) = 'blob' AND length(image_bytes) BETWEEN 1 AND 10485760)
        OR (status NOT IN ('pending', 'approved') AND image_format IS NULL AND image_bytes IS NULL))
);

CREATE UNIQUE INDEX one_pending_submission_per_assignment
    ON scheme_submissions (assignment_id) WHERE status = 'pending';
