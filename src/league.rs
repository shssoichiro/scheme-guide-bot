#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod test_support;

pub(crate) mod review;

use std::{path::Path, time::Duration};

use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::catalog::Team;

// Aggregate once so SQLite doesn't scan submission history for every current assignment.
const LAST_SUBMISSION_DATES_SQL: &str = "
    WITH qualifying_uploads AS (
        SELECT assignment_id, MAX(submitted_at) AS latest_upload
        FROM scheme_submissions
        WHERE status IN ('pending', 'approved')
        GROUP BY assignment_id
    )
    SELECT a.team_key, a.member_id, date(u.latest_upload, 'unixepoch')
    FROM team_assignments a
    LEFT JOIN qualifying_uploads u ON u.assignment_id = a.assignment_id
    WHERE a.ended_at IS NULL
    ORDER BY a.team_key";

pub(crate) struct League {
    connection: Connection,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LastSubmissionDateRow {
    pub team_key: String,
    pub member_id: u64,
    pub last_submission_date: Option<String>,
}

/// Optimized PNG pixels encoded for storage as a new Scheme Card.
pub(crate) struct SubmissionImage {
    pub bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UploadOutcome {
    Accepted {
        submission_id: i64,
        superseded_submission_id: Option<i64>,
    },
    Replay,
    AssignmentChanged,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AssignOutcome {
    Assigned,
    AlreadyAssigned,
    Occupied,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UnassignOutcome {
    Unassigned { closed_submission_id: Option<i64> },
    AlreadyUnassigned,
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

impl League {
    pub(crate) fn open(path: &Path, guild_id: u64) -> anyhow::Result<Self> {
        let mut connection = Connection::open(path).context("open League database")?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: u32 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let guild_id = guild_id.to_string();
        match version {
            0 => {
                let populated: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
                    [],
                    |row| row.get(0),
                )?;
                ensure!(!populated, "refusing to initialize a nonempty database");
                transaction
                    .execute_batch(include_str!("../migrations/0001_team_assignments.sql"))?;
                transaction.execute(
                    "INSERT INTO league_settings (id, guild_id) VALUES (1, ?1)",
                    [&guild_id],
                )?;
            }
            1..=3 => {
                let bound_guild: String = transaction
                    .query_row(
                        "SELECT guild_id FROM league_settings WHERE id = 1",
                        [],
                        |row| row.get(0),
                    )
                    .context("League database has no valid guild binding")?;
                ensure!(
                    bound_guild == guild_id,
                    "League database belongs to a different Discord server"
                );
                transaction.prepare(
                    "SELECT assignment_id, team_key, member_id, started_at, ended_at FROM team_assignments",
                ).context("League database has no valid Team Assignments table")?;
            }
            _ => anyhow::bail!("unsupported League database schema version {version}"),
        }
        if version < 2 {
            transaction.execute_batch(include_str!("../migrations/0002_scheme_submissions.sql"))?;
        }
        if version < 3 {
            transaction.execute_batch(include_str!("../migrations/0003_review_delivery.sql"))?;
            transaction.pragma_update(None, "user_version", 3)?;
        }
        transaction.prepare("SELECT approval_threshold FROM league_settings")?;
        transaction.prepare("SELECT submission_id, assignment_id, upload_interaction_id, submitted_at, approval_threshold, status, decision_at, image_format, image_bytes FROM scheme_submissions")?;
        transaction.prepare("SELECT submission_id, channel_id, message_id, rendered_status, problem FROM review_delivery")?;
        transaction
            .prepare("SELECT submission_id, admin_id, approved_at FROM submission_approvals")?;
        transaction.commit()?;
        Ok(Self { connection })
    }

    pub(crate) fn approval_threshold(&self) -> rusqlite::Result<i64> {
        self.connection.query_row(
            "SELECT approval_threshold FROM league_settings WHERE id = 1",
            [],
            |row| row.get(0),
        )
    }

    pub(crate) fn set_approval_threshold(&self, count: i64) -> rusqlite::Result<()> {
        let updated = self.connection.execute(
            "UPDATE league_settings SET approval_threshold = ?1 WHERE id = 1",
            [count],
        )?;
        if updated != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    pub(crate) fn assign(
        &mut self,
        team: &Team,
        member_id: u64,
    ) -> rusqlite::Result<AssignOutcome> {
        let member_id = member_id.to_string();
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: Option<String> = transaction
            .query_row(
                "SELECT member_id FROM team_assignments WHERE team_key = ?1 AND ended_at IS NULL",
                [team.key],
                |row| row.get(0),
            )
            .optional()?;

        let outcome = match current {
            Some(current) if current == member_id => AssignOutcome::AlreadyAssigned,
            Some(_) => AssignOutcome::Occupied,
            None => {
                transaction.execute(
                    "INSERT INTO team_assignments (team_key, member_id) VALUES (?1, ?2)",
                    params![team.key, member_id],
                )?;
                AssignOutcome::Assigned
            }
        };
        transaction.commit()?;
        Ok(outcome)
    }

    pub(crate) fn unassign(&mut self, team: &Team) -> rusqlite::Result<UnassignOutcome> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated: Option<(i64, i64)> = transaction
            .query_row(
                "UPDATE team_assignments SET ended_at = unixepoch()
             WHERE team_key = ?1 AND ended_at IS NULL RETURNING assignment_id, ended_at",
                [team.key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let outcome = if let Some((assignment_id, ended_at)) = updated {
            let closed_submission_id = transaction.query_row("UPDATE scheme_submissions SET status = 'assignment_ended', decision_at = ?1, image_format = NULL, image_bytes = NULL WHERE assignment_id = ?2 AND status = 'pending' RETURNING submission_id", params![ended_at, assignment_id], |row| row.get(0)).optional()?;
            UnassignOutcome::Unassigned {
                closed_submission_id,
            }
        } else {
            UnassignOutcome::AlreadyUnassigned
        };
        transaction.commit()?;
        Ok(outcome)
    }

    pub(crate) fn current_assignment_for(
        &self,
        team: &Team,
        member_id: u64,
    ) -> rusqlite::Result<Option<i64>> {
        self.connection.query_row("SELECT assignment_id FROM team_assignments WHERE team_key = ?1 AND member_id = ?2 AND ended_at IS NULL", params![team.key, member_id.to_string()], |row| row.get(0)).optional()
    }

    /// List each current assignment and its latest qualifying upload date in UTC.
    pub(crate) fn last_submission_dates(&self) -> rusqlite::Result<Vec<LastSubmissionDateRow>> {
        let mut statement = self.connection.prepare(LAST_SUBMISSION_DATES_SQL)?;
        statement
            .query_map([], |row| {
                Ok(LastSubmissionDateRow {
                    team_key: row.get(0)?,
                    member_id: snowflake(&row.get::<_, String>(1)?, 1)?,
                    last_submission_date: row.get(2)?,
                })
            })?
            .collect()
    }

    pub(crate) fn has_upload(&self, upload_id: u64) -> rusqlite::Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM scheme_submissions WHERE upload_interaction_id = ?1)",
            [upload_id.to_string()],
            |row| row.get(0),
        )
    }

    pub(crate) fn accept_submission(
        &mut self,
        team: &Team,
        assignment_id: i64,
        member_id: u64,
        upload_id: u64,
        image: &SubmissionImage,
    ) -> rusqlite::Result<UploadOutcome> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let upload_id = upload_id.to_string();
        let replay: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM scheme_submissions WHERE upload_interaction_id = ?1)",
            [&upload_id],
            |row| row.get(0),
        )?;
        if replay {
            return Ok(UploadOutcome::Replay);
        }
        let current: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM team_assignments WHERE assignment_id = ?1 AND team_key = ?2 AND member_id = ?3 AND ended_at IS NULL)", params![assignment_id, team.key, member_id.to_string()], |row| row.get(0))?;
        if !current {
            return Ok(UploadOutcome::AssignmentChanged);
        }
        let threshold: i64 = tx.query_row(
            "SELECT approval_threshold FROM league_settings WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let superseded_submission_id = tx.query_row("UPDATE scheme_submissions SET status = 'superseded', decision_at = unixepoch(), image_format = NULL, image_bytes = NULL WHERE assignment_id = ?1 AND status = 'pending' RETURNING submission_id", [assignment_id], |row| row.get(0)).optional()?;
        let submission_id = tx.query_row("INSERT INTO scheme_submissions (assignment_id, upload_interaction_id, approval_threshold, status, image_format, image_bytes) VALUES (?1, ?2, ?3, 'pending', 'png', ?4) RETURNING submission_id", params![assignment_id, upload_id, threshold, image.bytes], |row| row.get(0))?;
        tx.commit()?;
        Ok(UploadOutcome::Accepted {
            submission_id,
            superseded_submission_id,
        })
    }
}
