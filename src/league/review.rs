use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};

use super::League;
use crate::catalog::Team;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReviewStatus {
    Pending,
    Approved,
    Rejected,
    Superseded,
    AssignmentEnded,
}

impl ReviewStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
            Self::AssignmentEnded => "assignment_ended",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReviewProblem {
    OfficeUnverified,
    CreateFailed,
    StorageFailed,
    EditUnconfirmed,
    EditFailed,
    OldOfficeCleanupFailed,
}

impl ReviewProblem {
    fn as_str(self) -> &'static str {
        match self {
            Self::OfficeUnverified => "office_unverified",
            Self::CreateFailed => "create_failed",
            Self::StorageFailed => "storage_failed",
            Self::EditUnconfirmed => "edit_unconfirmed",
            Self::EditFailed => "edit_failed",
            Self::OldOfficeCleanupFailed => "old_office_cleanup_failed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReviewPost {
    pub channel_id: u64,
    pub message_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredImageFormat {
    Png,
    Jpeg,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StoredImage {
    pub format: StoredImageFormat,
    pub bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DecisionRecipient {
    pub member_id: u64,
    pub team_key: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ApprovalOutcome {
    ClosedOrStale,
    SelfApproval,
    Duplicate,
    Recorded { count: i64, threshold: i64 },
    Approved(DecisionRecipient),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ActiveSchemeCard {
    Unassigned,
    NoApprovedCard,
    Available(StoredImage),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ReviewEntry {
    pub submission_id: i64,
    pub team_key: String,
    pub member_id: u64,
    pub submitted_at: i64,
    pub approval_threshold: i64,
    pub approval_count: i64,
    pub status: ReviewStatus,
    pub post: Option<ReviewPost>,
    pub rendered_status: Option<ReviewStatus>,
    pub problem: Option<ReviewProblem>,
}

fn invalid(index: usize, message: &'static str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            message,
        )),
    )
}

fn snowflake(value: &str, index: usize) -> rusqlite::Result<u64> {
    value
        .parse::<u64>()
        .ok()
        .filter(|id| *id != 0)
        .ok_or_else(|| invalid(index, "invalid Discord ID"))
}

fn status(value: &str, index: usize) -> rusqlite::Result<ReviewStatus> {
    match value {
        "pending" => Ok(ReviewStatus::Pending),
        "approved" => Ok(ReviewStatus::Approved),
        "rejected" => Ok(ReviewStatus::Rejected),
        "superseded" => Ok(ReviewStatus::Superseded),
        "assignment_ended" => Ok(ReviewStatus::AssignmentEnded),
        _ => Err(invalid(index, "invalid review status")),
    }
}

fn problem(value: &str, index: usize) -> rusqlite::Result<ReviewProblem> {
    match value {
        "office_unverified" => Ok(ReviewProblem::OfficeUnverified),
        "create_failed" => Ok(ReviewProblem::CreateFailed),
        "storage_failed" => Ok(ReviewProblem::StorageFailed),
        "edit_unconfirmed" => Ok(ReviewProblem::EditUnconfirmed),
        "edit_failed" => Ok(ReviewProblem::EditFailed),
        "old_office_cleanup_failed" => Ok(ReviewProblem::OldOfficeCleanupFailed),
        _ => Err(invalid(index, "invalid review problem")),
    }
}

fn stored_image(row: &Row<'_>) -> rusqlite::Result<StoredImage> {
    let format = match row.get::<_, String>(0)?.as_str() {
        "png" => StoredImageFormat::Png,
        "jpeg" => StoredImageFormat::Jpeg,
        _ => return Err(invalid(0, "invalid image format")),
    };
    Ok(StoredImage {
        format,
        bytes: row.get(1)?,
    })
}

fn pending_review(
    tx: &rusqlite::Transaction<'_>,
    submission_id: i64,
    post: ReviewPost,
) -> rusqlite::Result<Option<(DecisionRecipient, i64)>> {
    tx.query_row(
        "SELECT a.team_key, a.member_id, s.approval_threshold FROM scheme_submissions s
         JOIN team_assignments a ON a.assignment_id = s.assignment_id
         JOIN review_delivery d ON d.submission_id = s.submission_id
         WHERE s.submission_id = ?1 AND s.status = 'pending' AND a.ended_at IS NULL
           AND d.channel_id = ?2 AND d.message_id = ?3",
        params![
            submission_id,
            post.channel_id.to_string(),
            post.message_id.to_string()
        ],
        |row| {
            Ok((
                DecisionRecipient {
                    team_key: row.get(0)?,
                    member_id: snowflake(&row.get::<_, String>(1)?, 1)?,
                },
                row.get(2)?,
            ))
        },
    )
    .optional()
}

impl League {
    /// Reject the current tracked submission. Caller must authorize the reviewer.
    pub(crate) fn reject_submission(
        &mut self,
        submission_id: i64,
        post: ReviewPost,
    ) -> rusqlite::Result<Option<DecisionRecipient>> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((recipient, _)) = pending_review(&tx, submission_id, post)? else {
            return Ok(None);
        };
        let changed = tx.execute(
            "UPDATE scheme_submissions SET status = 'rejected', decision_at = unixepoch(),
             image_format = NULL, image_bytes = NULL WHERE submission_id = ?1 AND status = 'pending'",
            [submission_id],
        )?;
        if changed != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        tx.commit()?;
        Ok(Some(recipient))
    }

    /// Record a vote for the current tracked post. Caller must authorize the reviewer.
    pub(crate) fn approve_submission(
        &mut self,
        submission_id: i64,
        post: ReviewPost,
        reviewer_id: u64,
    ) -> rusqlite::Result<ApprovalOutcome> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((recipient, threshold)) = pending_review(&tx, submission_id, post)? else {
            return Ok(ApprovalOutcome::ClosedOrStale);
        };
        if recipient.member_id == reviewer_id {
            return Ok(ApprovalOutcome::SelfApproval);
        }
        let reviewer_id = reviewer_id.to_string();
        let inserted = tx.execute(
            "INSERT INTO submission_approvals (submission_id, admin_id) VALUES (?1, ?2)
             ON CONFLICT(submission_id, admin_id) DO NOTHING",
            params![submission_id, reviewer_id],
        )?;
        if inserted == 0 {
            return Ok(ApprovalOutcome::Duplicate);
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM submission_approvals WHERE submission_id = ?1",
            [submission_id],
            |row| row.get(0),
        )?;
        let outcome = if count >= threshold {
            let updated = tx.execute(
                "UPDATE scheme_submissions SET status = 'approved', decision_at = unixepoch()
                 WHERE submission_id = ?1 AND status = 'pending'",
                [submission_id],
            )?;
            if updated != 1 {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            ApprovalOutcome::Approved(recipient)
        } else {
            ApprovalOutcome::Recorded { count, threshold }
        };
        tx.commit()?;
        Ok(outcome)
    }

    /// Resolve the latest approved image for the current assignment, if any.
    pub(crate) fn active_scheme_card(&self, team: &Team) -> rusqlite::Result<ActiveSchemeCard> {
        self.connection
            .query_row(
                "SELECT s.image_format, s.image_bytes FROM team_assignments a
             LEFT JOIN scheme_submissions s ON s.submission_id = (
                 SELECT submission_id FROM scheme_submissions
                 WHERE assignment_id = a.assignment_id AND status = 'approved'
                 ORDER BY submission_id DESC LIMIT 1
             )
             WHERE a.team_key = ?1 AND a.ended_at IS NULL",
                [team.key],
                |row| {
                    if row.get::<_, Option<String>>(0)?.is_none() {
                        Ok(ActiveSchemeCard::NoApprovedCard)
                    } else {
                        Ok(ActiveSchemeCard::Available(stored_image(row)?))
                    }
                },
            )
            .optional()
            .map(|card| card.unwrap_or(ActiveSchemeCard::Unassigned))
    }

    pub(crate) fn review_entry(&self, id: i64) -> rusqlite::Result<Option<ReviewEntry>> {
        self.connection.query_row(
            "SELECT s.submission_id, a.team_key, a.member_id, s.approval_threshold,
                    (SELECT count(*) FROM submission_approvals v WHERE v.submission_id = s.submission_id),
                    s.status, d.channel_id, d.message_id, d.rendered_status, d.problem, s.submitted_at
             FROM scheme_submissions s JOIN team_assignments a ON a.assignment_id = s.assignment_id
             LEFT JOIN review_delivery d ON d.submission_id = s.submission_id WHERE s.submission_id = ?1",
            [id],
            |row| {
                let channel: Option<String> = row.get(6)?;
                let message: Option<String> = row.get(7)?;
                let post = match (channel, message) {
                    (None, None) => None,
                    (Some(channel), Some(message)) => Some(ReviewPost { channel_id: snowflake(&channel, 6)?, message_id: snowflake(&message, 7)? }),
                    _ => return Err(invalid(6, "incomplete review post")),
                };
                let rendered: Option<String> = row.get(8)?;
                let issue: Option<String> = row.get(9)?;
                Ok(ReviewEntry {
                    submission_id: row.get(0)?,
                    team_key: row.get(1)?,
                    member_id: snowflake(&row.get::<_, String>(2)?, 2)?,
                    submitted_at: row.get(10)?,
                    approval_threshold: row.get(3)?,
                    approval_count: row.get(4)?,
                    status: status(&row.get::<_, String>(5)?, 5)?,
                    post,
                    rendered_status: rendered.as_deref().map(|s| status(s, 8)).transpose()?,
                    problem: issue.as_deref().map(|s| problem(s, 9)).transpose()?,
                })
            },
        ).optional()
    }

    pub(crate) fn review_queue(&self, team: Option<&Team>) -> rusqlite::Result<Vec<ReviewEntry>> {
        let mut statement = self.connection.prepare(
            "SELECT s.submission_id FROM scheme_submissions s
             JOIN team_assignments a ON a.assignment_id = s.assignment_id
             LEFT JOIN review_delivery d ON d.submission_id = s.submission_id
             WHERE (?1 IS NULL OR a.team_key = ?1) AND
               ((s.status = 'pending' AND a.ended_at IS NULL) OR
                (s.status != 'pending' AND d.channel_id IS NOT NULL AND
                 (d.rendered_status IS NOT s.status OR d.problem IS NOT NULL)))
             ORDER BY a.team_key, (s.status = 'pending'), s.submission_id",
        )?;
        let ids = statement
            .query_map([team.map(|team| team.key)], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|id| {
                self.review_entry(id)?
                    .ok_or(rusqlite::Error::QueryReturnedNoRows)
            })
            .collect()
    }

    pub(crate) fn review_image(&self, id: i64) -> rusqlite::Result<Option<StoredImage>> {
        self.connection
            .query_row(
                "SELECT s.image_format, s.image_bytes FROM scheme_submissions s
             JOIN team_assignments a ON a.assignment_id = s.assignment_id
             WHERE s.submission_id = ?1 AND s.status = 'pending' AND a.ended_at IS NULL",
                [id],
                stored_image,
            )
            .optional()
    }

    pub(crate) fn track_review_post(&self, id: i64, post: ReviewPost) -> rusqlite::Result<()> {
        if post.channel_id == 0 || post.message_id == 0 {
            return Err(invalid(0, "invalid Discord ID"));
        }
        let count = self.connection.execute(
            "INSERT INTO review_delivery (submission_id, channel_id, message_id)
             VALUES (?1, ?2, ?3) ON CONFLICT(submission_id) DO UPDATE
             SET channel_id = excluded.channel_id, message_id = excluded.message_id, rendered_status = NULL, problem = NULL",
            params![id, post.channel_id.to_string(), post.message_id.to_string()],
        )?;
        if count != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    pub(crate) fn forget_review_post(&self, id: i64) -> rusqlite::Result<()> {
        self.connection
            .execute("DELETE FROM review_delivery WHERE submission_id = ?1", [id])?;
        Ok(())
    }

    pub(crate) fn mark_review_rendered(
        &self,
        id: i64,
        status: ReviewStatus,
    ) -> rusqlite::Result<()> {
        let count = self.connection.execute("UPDATE review_delivery SET rendered_status = ?2, problem = CASE WHEN problem = 'edit_unconfirmed' THEN problem ELSE NULL END WHERE submission_id = ?1 AND channel_id IS NOT NULL", params![id, status.as_str()])?;
        if count != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    pub(crate) fn record_review_problem(
        &self,
        id: i64,
        problem: ReviewProblem,
    ) -> rusqlite::Result<()> {
        self.connection.execute("INSERT INTO review_delivery (submission_id, problem) VALUES (?1, ?2) ON CONFLICT(submission_id) DO UPDATE SET problem = CASE WHEN problem = 'edit_unconfirmed' THEN problem ELSE excluded.problem END", params![id, problem.as_str()])?;
        Ok(())
    }

    // Only the attempt that installed a fresh marker may resolve it.
    pub(crate) fn finish_review_attempt(
        &self,
        id: i64,
        prior_uncertain: bool,
        rendered: bool,
        problem: Option<ReviewProblem>,
    ) -> rusqlite::Result<()> {
        let count = self.connection.execute(
            "UPDATE review_delivery SET rendered_status = CASE WHEN ?2 THEN 'pending' ELSE rendered_status END,
             problem = CASE WHEN ?3 THEN 'edit_unconfirmed' ELSE ?4 END
             WHERE submission_id = ?1 AND channel_id IS NOT NULL",
            params![id, rendered, prior_uncertain, problem.map(ReviewProblem::as_str)],
        )?;
        if count != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }
}
