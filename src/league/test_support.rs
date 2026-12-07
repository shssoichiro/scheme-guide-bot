use rusqlite::Connection;
use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AssignmentRow {
    pub id: i64,
    pub team_key: String,
    pub member_id: u64,
    pub started_at: i64,
    pub ended_at: Option<i64>,
}

pub(crate) fn assignment_rows(path: &Path) -> anyhow::Result<Vec<AssignmentRow>> {
    let connection = Connection::open(path)?;
    let mut statement = connection.prepare(
        "SELECT assignment_id, team_key, member_id, started_at, ended_at
         FROM team_assignments ORDER BY assignment_id",
    )?;
    statement
        .query([])?
        .and_then(|row| {
            Ok::<_, anyhow::Error>(AssignmentRow {
                id: row.get(0)?,
                team_key: row.get(1)?,
                member_id: row.get::<_, String>(2)?.parse()?,
                started_at: row.get(3)?,
                ended_at: row.get(4)?,
            })
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SubmissionRow {
    pub id: i64,
    pub assignment_id: i64,
    pub upload_id: String,
    pub submitted_at: i64,
    pub approval_threshold: i64,
    pub status: String,
    pub decision_at: Option<i64>,
    pub image_format: Option<String>,
    pub image_bytes: Option<Vec<u8>>,
}

pub(crate) fn submission_rows(path: &Path) -> anyhow::Result<Vec<SubmissionRow>> {
    let connection = Connection::open(path)?;
    let mut statement = connection.prepare(
        "SELECT submission_id, assignment_id, upload_interaction_id, submitted_at,
         approval_threshold, status, decision_at, image_format, image_bytes
         FROM scheme_submissions ORDER BY submission_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(SubmissionRow {
            id: row.get(0)?,
            assignment_id: row.get(1)?,
            upload_id: row.get(2)?,
            submitted_at: row.get(3)?,
            approval_threshold: row.get(4)?,
            status: row.get(5)?,
            decision_at: row.get(6)?,
            image_format: row.get(7)?,
            image_bytes: row.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}
