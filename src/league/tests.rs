use super::*;
use crate::catalog::find_team;
use rusqlite::{Connection, ErrorCode};
use std::{sync::Barrier, thread};

#[test]
fn assignments_survive_reopen_and_require_explicit_handoff() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let oregon = find_team("oregon").expect("Oregon is in the catalog");
    let texas = find_team("texas").expect("Texas is in the catalog");
    let mut league = League::open(&path, 100)?;
    assert_eq!(league.assign(oregon, u64::MAX)?, AssignOutcome::Assigned);
    assert_eq!(league.assign(texas, u64::MAX)?, AssignOutcome::Assigned);
    let original_rows = test_support::assignment_rows(&path)?;
    assert_eq!(
        league.assign(oregon, u64::MAX)?,
        AssignOutcome::AlreadyAssigned
    );
    assert_eq!(league.assign(oregon, 201)?, AssignOutcome::Occupied);
    drop(league);

    let mut league = League::open(&path, 100)?;
    assert_eq!(test_support::assignment_rows(&path)?, original_rows);
    assert_eq!(league.unassign(oregon)?, UnassignOutcome::Unassigned);
    let ended_rows = test_support::assignment_rows(&path)?;
    assert_eq!(league.unassign(oregon)?, UnassignOutcome::AlreadyUnassigned);
    assert_eq!(test_support::assignment_rows(&path)?, ended_rows);
    assert_eq!(league.assign(oregon, 201)?, AssignOutcome::Assigned);

    let rows = test_support::assignment_rows(&path)?;
    assert_eq!(rows.len(), 3);
    assert!(rows[0].ended_at.is_some());
    assert_ne!(rows[0].id, rows[2].id);
    let current: Vec<_> = rows
        .iter()
        .filter(|row| row.ended_at.is_none())
        .map(|row| (row.team_key.as_str(), row.member_id))
        .collect();
    assert_eq!(current, [("texas", u64::MAX), ("oregon", 201)]);
    Ok(())
}

#[test]
fn reopen_in_other_guild_preserves_binding_and_rows() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    league.assign(find_team("oregon").expect("Oregon is in the catalog"), 201)?;
    drop(league);
    let original_rows = test_support::assignment_rows(&path)?;

    assert!(League::open(&path, 101).is_err());
    assert!(League::open(&path, 100).is_ok());
    let guild_id: String = Connection::open(&path)?.query_row(
        "SELECT guild_id FROM league_settings WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(guild_id, "100");
    assert_eq!(test_support::assignment_rows(&path)?, original_rows);
    Ok(())
}

#[test]
fn open_does_not_bind_unrelated_database() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("other.sqlite3");
    let connection = Connection::open(&path)?;
    connection.execute_batch("CREATE TABLE unrelated (value TEXT);")?;

    assert!(League::open(&path, 100).is_err());
    let objects = connection
        .prepare("SELECT name FROM sqlite_schema ORDER BY name")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(objects, ["unrelated"]);
    Ok(())
}

#[test]
fn competing_assigns_leave_one_current_row() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut first = League::open(&path, 100)?;
    let mut second = League::open(&path, 100)?;
    let oregon = find_team("oregon").expect("Oregon is in the catalog");
    let barrier = Barrier::new(2);
    let pair = thread::scope(|scope| {
        let left = scope.spawn(|| {
            barrier.wait();
            first.assign(oregon, 201)
        });
        barrier.wait();
        let right = second.assign(oregon, 202);
        Ok::<_, rusqlite::Error>((left.join().expect("writer panicked")?, right?))
    })?;
    assert!(matches!(
        pair,
        (AssignOutcome::Assigned, AssignOutcome::Occupied)
            | (AssignOutcome::Occupied, AssignOutcome::Assigned)
    ));
    assert_eq!(test_support::assignment_rows(&path)?.len(), 1);
    let duplicate = Connection::open(&path)?
        .execute(
            "INSERT INTO team_assignments (team_key, member_id) VALUES ('oregon', '203')",
            [],
        )
        .expect_err("SQLite must reject a second current assignment");
    assert_eq!(
        duplicate.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
    Ok(())
}
