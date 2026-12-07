use super::*;
use crate::catalog::find_team;
use rusqlite::{Connection, ErrorCode};
use std::{sync::Barrier, thread};
use test_support::{assignment_rows, submission_rows};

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

#[test]
fn submission_replacement_and_handoff_are_atomic() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let team = find_team("oregon").expect("Oregon");
    let mut league = League::open(&path, 100)?;
    league.assign(team, 201)?;
    let assignment = league
        .current_assignment_for(team, 201)?
        .expect("assignment");
    let image = SubmissionImage {
        format: ImageFormat::Png,
        bytes: vec![1, 2],
    };
    assert_eq!(
        league.accept_submission(team, assignment, 201, u64::MAX, &image)?,
        UploadOutcome::Accepted
    );
    assert_eq!(
        league.accept_submission(team, assignment, 201, u64::MAX, &image)?,
        UploadOutcome::Replay
    );
    let before = submission_rows(&path)?;
    let connection = Connection::open(&path)?;
    connection.execute_batch("CREATE TRIGGER reject_upload BEFORE INSERT ON scheme_submissions WHEN NEW.upload_interaction_id = '302' BEGIN SELECT RAISE(ABORT, 'failed'); END;")?;
    assert!(
        league
            .accept_submission(team, assignment, 201, 302, &image)
            .is_err()
    );
    assert_eq!(submission_rows(&path)?, before);
    let status: String =
        connection.query_row("SELECT status FROM scheme_submissions", [], |r| r.get(0))?;
    assert_eq!(status, "pending");
    assert!(!league.has_upload(302)?);
    connection.execute_batch("DROP TRIGGER reject_upload")?;
    assert_eq!(
        league.accept_submission(team, assignment, 201, 302, &image)?,
        UploadOutcome::Accepted
    );
    league.unassign(team)?;
    league.assign(team, 201)?;
    assert_eq!(
        league.accept_submission(team, assignment, 201, 303, &image)?,
        UploadOutcome::AssignmentChanged
    );
    let pending: i64 = connection.query_row(
        "SELECT count(*) FROM scheme_submissions WHERE status = 'pending'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(pending, 0);
    Ok(())
}

#[test]
fn v1_upgrade_preserves_assignments_and_binding() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let db = Connection::open(&path)?;
    db.execute_batch(include_str!("../../migrations/0001_team_assignments.sql"))?;
    db.execute_batch(
        "INSERT INTO league_settings (id, guild_id) VALUES (1, '100');
        INSERT INTO team_assignments (team_key, member_id) VALUES ('oregon', '201');
        PRAGMA user_version = 1;",
    )?;
    let original = assignment_rows(&path)?;
    assert!(League::open(&path, 101).is_err());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        1
    );
    let league = League::open(&path, 100)?;
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        2
    );
    assert_eq!(assignment_rows(&path)?, original);
    let team = find_team("oregon").expect("Oregon");
    assert_eq!(
        league.current_assignment_for(team, 201)?,
        Some(original[0].id)
    );
    assert_eq!(league.current_assignment_for(team, 202)?, None);
    assert_eq!(
        db.query_row("SELECT approval_threshold FROM league_settings", [], |r| {
            r.get::<_, i64>(0)
        })?,
        1
    );
    Ok(())
}

#[test]
fn replacement_survives_reopen_without_touching_approved_history() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let team = find_team("oregon").expect("Oregon");
    let mut league = League::open(&path, 100)?;
    league.assign(team, 201)?;
    let id = league
        .current_assignment_for(team, 201)?
        .expect("assignment");
    let db = Connection::open(&path)?;
    db.execute("INSERT INTO scheme_submissions (assignment_id, upload_interaction_id, approval_threshold, status, decision_at, image_format, image_bytes) VALUES (?1, '300', 1, 'approved', unixepoch(), 'png', x'01')", [id])?;
    let approved_before = submission_rows(&path)?.remove(0);
    let png = SubmissionImage {
        format: ImageFormat::Png,
        bytes: vec![1],
    };
    let jpeg = SubmissionImage {
        format: ImageFormat::Jpeg,
        bytes: vec![2, 3],
    };
    assert_eq!(
        league.accept_submission(team, id, 201, 301, &png)?,
        UploadOutcome::Accepted
    );
    db.execute("UPDATE league_settings SET approval_threshold = 2", [])?;
    assert_eq!(
        league.accept_submission(team, id, 201, 302, &jpeg)?,
        UploadOutcome::Accepted
    );
    drop(league);
    let _league = League::open(&path, 100)?;
    let rows = submission_rows(&path)?;
    assert_eq!(rows[0], approved_before);
    assert_eq!(rows[1].approval_threshold, 1);
    assert!(rows[1].submitted_at >= assignment_rows(&path)?[0].started_at);
    assert_eq!(rows[1].status, "superseded");
    assert!(
        rows[1].decision_at.is_some()
            && rows[1].image_format.is_none()
            && rows[1].image_bytes.is_none()
    );
    assert_eq!(rows[2].approval_threshold, 2);
    assert_eq!(rows[2].status, "pending");
    assert_eq!(rows[2].upload_id, "302");
    assert_eq!(rows[2].image_format.as_deref(), Some("jpeg"));
    assert_eq!(rows[2].image_bytes.as_deref(), Some(jpeg.bytes.as_slice()));
    let err = db.execute("INSERT INTO scheme_submissions (assignment_id, upload_interaction_id, approval_threshold, status, image_format, image_bytes) VALUES (?1, '303', 1, 'pending', 'png', x'01')", [id]).expect_err("duplicate pending");
    assert_eq!(
        err.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
    Ok(())
}

#[test]
fn replay_is_a_noop_before_and_after_handoff() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let team = find_team("oregon").expect("Oregon");
    let mut league = League::open(&path, 100)?;
    league.assign(team, 201)?;
    let id = league
        .current_assignment_for(team, 201)?
        .expect("assignment");
    let image = SubmissionImage {
        format: ImageFormat::Png,
        bytes: vec![1],
    };
    league.accept_submission(team, id, 201, u64::MAX, &image)?;
    let before = submission_rows(&path)?;
    assert_eq!(
        league.accept_submission(team, id, 201, u64::MAX, &image)?,
        UploadOutcome::Replay
    );
    assert_eq!(submission_rows(&path)?, before);
    league.accept_submission(team, id, 201, 302, &image)?;
    let before = submission_rows(&path)?;
    assert_eq!(
        league.accept_submission(team, id, 201, u64::MAX, &image)?,
        UploadOutcome::Replay
    );
    assert_eq!(submission_rows(&path)?, before);
    league.unassign(team)?;
    league.assign(team, 201)?;
    let new_id = league
        .current_assignment_for(team, 201)?
        .expect("new assignment");
    let before = submission_rows(&path)?;
    for upload in [u64::MAX, 302] {
        assert_eq!(
            league.accept_submission(team, new_id, 201, upload, &image)?,
            UploadOutcome::Replay
        );
    }
    assert_eq!(submission_rows(&path)?, before);
    assert!(league.has_upload(u64::MAX)?);
    Ok(())
}

#[test]
fn failed_pending_cleanup_rolls_back_unassign() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let team = find_team("oregon").expect("Oregon");
    let mut league = League::open(&path, 100)?;
    league.assign(team, 201)?;
    let id = league
        .current_assignment_for(team, 201)?
        .expect("assignment");
    league.accept_submission(
        team,
        id,
        201,
        301,
        &SubmissionImage {
            format: ImageFormat::Png,
            bytes: vec![1],
        },
    )?;
    let before = submission_rows(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch("CREATE TRIGGER abort_cleanup BEFORE UPDATE ON scheme_submissions BEGIN SELECT RAISE(ABORT, 'failed'); END;")?;
    assert!(league.unassign(team).is_err());
    assert_eq!(league.current_assignment_for(team, 201)?, Some(id));
    assert_eq!(submission_rows(&path)?, before);
    Ok(())
}

#[test]
fn handoff_and_acceptance_serialize_on_separate_connections() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let team = find_team("oregon").expect("Oregon");
    let mut first = League::open(&path, 100)?;
    let mut second = League::open(&path, 100)?;
    first.assign(team, 201)?;
    let id = first
        .current_assignment_for(team, 201)?
        .expect("assignment");
    let image = SubmissionImage {
        format: ImageFormat::Png,
        bytes: vec![1],
    };
    first.accept_submission(team, id, 201, 301, &image)?;
    let barrier = Barrier::new(2);
    let result = thread::scope(|scope| {
        let upload = scope.spawn(|| {
            barrier.wait();
            first.accept_submission(team, id, 201, 302, &image)
        });
        barrier.wait();
        second.unassign(team)?;
        second.assign(team, 202)?;
        upload.join().expect("upload thread")
    })?;
    assert!(matches!(
        result,
        UploadOutcome::Accepted | UploadOutcome::AssignmentChanged
    ));
    assert!(
        second
            .current_assignment_for(team, 202)?
            .is_some_and(|new_id| new_id != id)
    );
    let rows = submission_rows(&path)?;
    assert!(
        rows.iter()
            .all(|row| row.status != "pending" && row.image_bytes.is_none())
    );
    assert_eq!(
        rows.iter()
            .find(|row| row.upload_id == "302")
            .map(|row| row.status.as_str()),
        (result == UploadOutcome::Accepted).then_some("assignment_ended")
    );
    second.unassign(team)?;
    second.assign(team, 201)?;
    assert_eq!(
        second.accept_submission(team, id, 201, 303, &image)?,
        UploadOutcome::AssignmentChanged
    );
    assert!(!second.has_upload(303)?);
    Ok(())
}
