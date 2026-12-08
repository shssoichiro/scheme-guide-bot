CREATE TABLE review_delivery (
    submission_id INTEGER PRIMARY KEY REFERENCES scheme_submissions(submission_id),
    channel_id TEXT,
    message_id TEXT,
    rendered_status TEXT CHECK (rendered_status IN ('pending', 'approved', 'rejected', 'superseded', 'assignment_ended')),
    problem TEXT CHECK (problem IN ('office_unverified', 'create_failed', 'storage_failed', 'edit_unconfirmed', 'edit_failed', 'old_office_cleanup_failed')),
    CHECK ((channel_id IS NULL AND message_id IS NULL) OR (channel_id IS NOT NULL AND message_id IS NOT NULL)),
    CHECK (rendered_status IS NULL OR channel_id IS NOT NULL),
    UNIQUE (channel_id, message_id)
);

CREATE TABLE submission_approvals (
    submission_id INTEGER NOT NULL REFERENCES scheme_submissions(submission_id),
    admin_id TEXT NOT NULL,
    approved_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (submission_id, admin_id)
);
