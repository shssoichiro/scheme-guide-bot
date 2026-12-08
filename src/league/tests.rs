use super::*;
use crate::catalog::find_team;
use rusqlite::{Connection, ErrorCode};
use std::{sync::Barrier, thread};
use test_support::{assignment_rows, submission_rows};

#[test]
fn approval_threshold_survives_reopen_and_rejects_invalid_writes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let league = League::open(&path, 100)?;
    assert_eq!(league.approval_threshold()?, 1);
    league.set_approval_threshold(2)?;
    drop(league);

    let league = League::open(&path, 100)?;
    assert_eq!(league.approval_threshold()?, 2);
    for count in [0, -1] {
        let error = league
            .set_approval_threshold(count)
            .expect_err("nonpositive threshold");
        assert_eq!(
            error.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation)
        );
        assert_eq!(league.approval_threshold()?, 2);
    }
    Ok(())
}

#[test]
fn threshold_change_preserves_pending_progress_and_stamps_new_uploads() -> anyhow::Result<()> {
    use super::review::ReviewStatus;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    let oregon = find_team("oregon").expect("Oregon");
    let texas = find_team("texas").expect("Texas");
    league.assign(oregon, 201)?;
    league.assign(texas, 203)?;
    let oregon_assignment = league
        .current_assignment_for(oregon, 201)?
        .expect("assignment");
    let texas_assignment = league
        .current_assignment_for(texas, 203)?
        .expect("assignment");
    let image = SubmissionImage { bytes: vec![1] };
    league.set_approval_threshold(2)?;
    let UploadOutcome::Accepted {
        submission_id: old_id,
        superseded_submission_id: None,
    } = league.accept_submission(oregon, oregon_assignment, 201, 301, &image)?
    else {
        panic!("expected Oregon's first submission");
    };
    let db = Connection::open(&path)?;
    db.execute(
        "INSERT INTO submission_approvals (submission_id, admin_id) VALUES (?1, '202')",
        [old_id],
    )?;
    let before = league.review_entry(old_id)?.expect("queued at 2");
    assert_eq!(
        (
            before.status,
            before.approval_count,
            before.approval_threshold
        ),
        (ReviewStatus::Pending, 1, 2)
    );
    let rows = submission_rows(&path)?;

    league.set_approval_threshold(1)?;
    assert_eq!(league.approval_threshold()?, 1);
    assert_eq!(league.review_entry(old_id)?, Some(before));
    assert_eq!(
        league.accept_submission(oregon, oregon_assignment, 201, 301, &image)?,
        UploadOutcome::Replay
    );
    assert_eq!(submission_rows(&path)?, rows);

    let UploadOutcome::Accepted {
        submission_id: texas_id,
        superseded_submission_id: None,
    } = league.accept_submission(texas, texas_assignment, 203, 302, &image)?
    else {
        panic!("expected Texas's first submission");
    };
    let UploadOutcome::Accepted {
        submission_id: replacement_id,
        superseded_submission_id,
    } = league.accept_submission(oregon, oregon_assignment, 201, 303, &image)?
    else {
        panic!("expected Oregon's replacement");
    };
    assert_eq!(superseded_submission_id, Some(old_id));
    assert_ne!(replacement_id, old_id);
    for (id, status, approvals, count) in [
        (old_id, ReviewStatus::Superseded, 1, 2),
        (texas_id, ReviewStatus::Pending, 0, 1),
        (replacement_id, ReviewStatus::Pending, 0, 1),
    ] {
        let entry = league.review_entry(id)?.expect("submission");
        assert_eq!(
            (entry.status, entry.approval_count, entry.approval_threshold),
            (status, approvals, count)
        );
    }
    Ok(())
}

#[test]
fn v2_upgrade_preserves_review_state_and_legacy_media() -> anyhow::Result<()> {
    use super::review::ReviewImageFormat;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let db = Connection::open(&path)?;
    db.execute_batch(include_str!("../../migrations/0001_team_assignments.sql"))?;
    db.execute_batch("INSERT INTO league_settings (id, guild_id) VALUES (1, '100');")?;
    db.execute_batch(include_str!("../../migrations/0002_scheme_submissions.sql"))?;
    let jpeg = include_bytes!("../../tests/fixtures/static.jpg").as_slice();
    db.execute_batch(
        "INSERT INTO team_assignments (team_key, member_id) VALUES ('oregon', '201');",
    )?;
    db.execute("INSERT INTO scheme_submissions (assignment_id, upload_interaction_id, approval_threshold, status, image_format, image_bytes) VALUES (1, '301', 2, 'pending', 'jpeg', ?1)", [jpeg])?;
    db.execute("INSERT INTO scheme_submissions (assignment_id, upload_interaction_id, approval_threshold, status, decision_at, image_format, image_bytes) VALUES (1, '302', 2, 'approved', unixepoch(), 'jpeg', ?1)", [jpeg])?;
    db.pragma_update(None, "user_version", 2)?;
    let original = submission_rows(&path)?;
    assert!(League::open(&path, 101).is_err());
    let league = League::open(&path, 100)?;
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        3
    );
    assert_eq!(submission_rows(&path)?, original);
    let entry = league.review_entry(original[0].id)?.expect("pending");
    assert_eq!(
        (entry.approval_count, entry.approval_threshold, entry.post),
        (0, 2, None)
    );
    let image = league.review_image(original[0].id)?.expect("image");
    assert_eq!(image.format, ReviewImageFormat::Jpeg);
    assert_eq!(image.bytes.as_slice(), jpeg);
    assert!(league.review_image(original[1].id)?.is_none());
    Ok(())
}

#[test]
fn review_delivery_records_tracking_progress_and_problems() -> anyhow::Result<()> {
    use super::review::{ReviewPost, ReviewProblem, ReviewStatus};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    let team = find_team("oregon").expect("Oregon");
    league.assign(team, 201)?;
    let assignment = league
        .current_assignment_for(team, 201)?
        .expect("assignment");
    league.accept_submission(
        team,
        assignment,
        201,
        301,
        &SubmissionImage { bytes: vec![1] },
    )?;
    let id = submission_rows(&path)?[0].id;
    let db = Connection::open(&path)?;
    db.execute(
        "INSERT INTO submission_approvals (submission_id, admin_id) VALUES (?1, '202')",
        [id],
    )?;
    let post = ReviewPost {
        channel_id: 120,
        message_id: 300,
    };
    assert!(
        league
            .mark_review_rendered(id, ReviewStatus::Pending)
            .is_err()
    );
    league.record_review_problem(id, ReviewProblem::CreateFailed)?;
    league.track_review_post(id, post)?;
    league.record_review_problem(id, ReviewProblem::EditUnconfirmed)?;
    let entry = league.review_entry(id)?.expect("entry");
    assert_eq!(entry.approval_count, 1);
    assert_eq!(entry.post, Some(post));
    assert_eq!(entry.problem, Some(ReviewProblem::EditUnconfirmed));
    league.mark_review_rendered(id, ReviewStatus::Pending)?;
    let entry = league.review_entry(id)?.expect("entry");
    assert_eq!(entry.rendered_status, Some(ReviewStatus::Pending));
    assert_eq!(entry.problem, None);
    league.forget_review_post(id)?;
    assert_eq!(league.review_entry(id)?.expect("entry").post, None);
    assert!(
        league
            .track_review_post(
                id,
                ReviewPost {
                    channel_id: 0,
                    message_id: 1
                }
            )
            .is_err()
    );
    db.execute(
        "UPDATE team_assignments SET member_id = '0' WHERE assignment_id = ?1",
        [assignment],
    )?;
    assert!(league.review_entry(id).is_err());
    Ok(())
}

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
    assert_eq!(
        league.unassign(oregon)?,
        UnassignOutcome::Unassigned {
            closed_submission_id: None
        }
    );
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
    let image = SubmissionImage { bytes: vec![1, 2] };
    let UploadOutcome::Accepted {
        submission_id: old_id,
        superseded_submission_id: None,
    } = league.accept_submission(team, assignment, 201, u64::MAX, &image)?
    else {
        panic!("expected first accepted submission");
    };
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
    let UploadOutcome::Accepted {
        submission_id: new_id,
        superseded_submission_id,
    } = league.accept_submission(team, assignment, 201, 302, &image)?
    else {
        panic!("expected replacement");
    };
    assert_ne!(new_id, old_id);
    assert_eq!(superseded_submission_id, Some(old_id));
    assert_eq!(submission_rows(&path)?[1].id, new_id);
    assert_eq!(
        league.unassign(team)?,
        UnassignOutcome::Unassigned {
            closed_submission_id: Some(new_id)
        }
    );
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
        3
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
    let other_team = find_team("texas").expect("Texas");
    league.assign(other_team, 202)?;
    let other_id = league
        .current_assignment_for(other_team, 202)?
        .expect("other assignment");
    let db = Connection::open(&path)?;
    let jpeg = include_bytes!("../../tests/fixtures/static.jpg").as_slice();
    db.execute(
        "INSERT INTO scheme_submissions (assignment_id, upload_interaction_id, approval_threshold, status, decision_at, image_format, image_bytes)
         VALUES (?1, '300', 1, 'approved', unixepoch(), 'jpeg', ?3),
                (?2, '299', 1, 'pending', NULL, 'jpeg', ?3)",
        params![id, other_id, jpeg],
    )?;
    let legacy_rows = submission_rows(&path)?;
    drop(league);
    let mut league = League::open(&path, 100)?;
    assert_eq!(submission_rows(&path)?, legacy_rows);

    let png = |gray| -> anyhow::Result<SubmissionImage> {
        let pixels = image::GrayImage::from_pixel(2, 2, image::Luma([gray]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut bytes, image::ImageFormat::Png)?;
        Ok(SubmissionImage {
            bytes: bytes.into_inner(),
        })
    };
    let replacement = png(180)?;
    assert!(matches!(
        league.accept_submission(team, id, 201, 301, &png(42)?)?,
        UploadOutcome::Accepted { .. }
    ));
    db.execute("UPDATE league_settings SET approval_threshold = 2", [])?;
    assert!(matches!(
        league.accept_submission(team, id, 201, 302, &replacement)?,
        UploadOutcome::Accepted { .. }
    ));
    drop(league);
    let _league = League::open(&path, 100)?;
    let rows = submission_rows(&path)?;
    assert_eq!(&rows[..2], legacy_rows.as_slice());
    assert_eq!(rows[2].approval_threshold, 1);
    assert!(rows[2].submitted_at >= assignment_rows(&path)?[0].started_at);
    assert_eq!(rows[2].status, "superseded");
    assert!(
        rows[2].decision_at.is_some()
            && rows[2].image_format.is_none()
            && rows[2].image_bytes.is_none()
    );
    assert_eq!(rows[3].approval_threshold, 2);
    assert_eq!(rows[3].status, "pending");
    assert_eq!(rows[3].upload_id, "302");
    assert_eq!(rows[3].image_format.as_deref(), Some("png"));
    assert_eq!(
        rows[3].image_bytes.as_deref(),
        Some(replacement.bytes.as_slice())
    );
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
    let image = SubmissionImage { bytes: vec![1] };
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
    league.accept_submission(team, id, 201, 301, &SubmissionImage { bytes: vec![1] })?;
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
    let image = SubmissionImage { bytes: vec![1] };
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
        UploadOutcome::Accepted { .. } | UploadOutcome::AssignmentChanged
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
        matches!(result, UploadOutcome::Accepted { .. }).then_some("assignment_ended")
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
