#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod test_support;

use std::{path::Path, time::Duration};

use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::catalog::Team;

pub(crate) struct League {
    connection: Connection,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AssignOutcome {
    Assigned,
    AlreadyAssigned,
    Occupied,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UnassignOutcome {
    Unassigned,
    AlreadyUnassigned,
}

impl League {
    pub(crate) fn open(path: &Path, guild_id: u64) -> anyhow::Result<Self> {
        let mut connection = Connection::open(path).context("open League database")?;
        connection.busy_timeout(Duration::from_secs(5))?;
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
                transaction.pragma_update(None, "user_version", 1)?;
            }
            1 => {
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
        transaction.commit()?;
        Ok(Self { connection })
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
        let updated = self.connection.execute(
            "UPDATE team_assignments SET ended_at = unixepoch()
             WHERE team_key = ?1 AND ended_at IS NULL",
            [team.key],
        )?;
        Ok(if updated == 0 {
            UnassignOutcome::AlreadyUnassigned
        } else {
            UnassignOutcome::Unassigned
        })
    }
}
