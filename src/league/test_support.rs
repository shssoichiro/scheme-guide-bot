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
