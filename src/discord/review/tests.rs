use super::*;
use crate::league::{SubmissionImage, test_support::submission_rows};
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
};

#[derive(Default)]
pub(crate) struct Fake {
    pub(crate) posts: Mutex<HashMap<u64, ReviewEdit>>,
    pub(crate) verifies: Mutex<VecDeque<bool>>,
    pub(crate) create_fails: Mutex<bool>,
    pub(crate) edit_failure: Mutex<Option<EditFailure>>,
    pub(crate) league: Mutex<Option<Arc<Mutex<League>>>>,
    pub(crate) submission_id: Mutex<i64>,
    pub(crate) creates: Mutex<usize>,
    pub(crate) verify_calls: Mutex<usize>,
    pub(crate) edit_calls: Mutex<usize>,
}

#[async_trait]
impl ReviewTransport for Fake {
    async fn verify_office(&self) -> bool {
        *self.verify_calls.lock().unwrap() += 1;
        self.verifies.lock().unwrap().pop_front().unwrap_or(true)
    }
    async fn create_placeholder(&self) -> Option<ReviewPost> {
        *self.creates.lock().unwrap() += 1;
        let mut posts = self.posts.lock().unwrap();
        let id = 1000 + posts.len() as u64;
        posts.insert(
            id,
            ReviewEdit {
                content: "Preparing a Review Post.".into(),
                image: None,
            },
        );
        (!*self.create_fails.lock().unwrap()).then_some(ReviewPost {
            channel_id: 120,
            message_id: id,
        })
    }
    async fn edit(&self, post: ReviewPost, change: ReviewEdit) -> Result<(), EditFailure> {
        *self.edit_calls.lock().unwrap() += 1;
        if change.image.is_some() {
            let league = self.league.lock().unwrap();
            if let Some(league) = league.as_ref() {
                let store = league.lock().unwrap();
                let entry = store
                    .review_entry(*self.submission_id.lock().unwrap())
                    .unwrap()
                    .unwrap();
                assert_eq!(entry.post, Some(post));
                assert_eq!(entry.status, ReviewStatus::Pending);
                assert_eq!(
                    change.image.as_ref().unwrap().bytes,
                    store
                        .review_image(entry.submission_id)
                        .unwrap()
                        .unwrap()
                        .bytes
                );
            }
        }
        if let Some(failure) = self.edit_failure.lock().unwrap().take() {
            return Err(failure);
        }
        let mut posts = self.posts.lock().unwrap();
        if !posts.contains_key(&post.message_id) {
            return Err(EditFailure::Missing);
        }
        posts.insert(post.message_id, change);
        Ok(())
    }
}

pub(crate) fn fixture() -> anyhow::Result<(tempfile::TempDir, Arc<Mutex<League>>, i64)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    let team = find_team("oregon").unwrap();
    league.assign(team, 201)?;
    let assignment = league.current_assignment_for(team, 201)?.unwrap();
    let conn = rusqlite::Connection::open(&path)?;
    conn.execute("UPDATE league_settings SET approval_threshold = 2", [])?;
    league.accept_submission(
        team,
        assignment,
        201,
        301,
        &SubmissionImage {
            bytes: vec![1, 2, 3],
        },
    )?;
    let id = submission_rows(&path)?[0].id;
    conn.execute(
        "INSERT INTO submission_approvals (submission_id, admin_id) VALUES (?1, '202')",
        [id],
    )?;
    Ok((dir, Arc::new(Mutex::new(league)), id))
}

#[tokio::test]
async fn ambiguous_create_or_tracking_failure_leaves_only_text() -> anyhow::Result<()> {
    for tracking_fails in [false, true] {
        let (dir, league, id) = fixture()?;
        let fake = Fake::default();
        if tracking_fails {
            rusqlite::Connection::open(dir.path().join("league.sqlite3"))?.execute_batch(
                "CREATE TRIGGER fail_tracking BEFORE INSERT ON review_delivery WHEN NEW.channel_id IS NOT NULL BEGIN SELECT RAISE(ABORT, 'fail'); END;"
            )?;
        } else {
            *fake.create_fails.lock().unwrap() = true;
        }
        let gate = tokio::sync::Mutex::new(());
        let delivery = ReviewDelivery {
            league: &league,
            gate: &gate,
            transport: &fake,
            office_id: ChannelId::new(120),
        };
        assert_eq!(
            delivery.project_locked(id, &gate.lock().await).await,
            DeliveryOutcome::NeedsRecovery
        );
        assert!(
            fake.posts
                .lock()
                .unwrap()
                .values()
                .all(|p| p.image.is_none())
        );
        assert_eq!(
            league.lock().unwrap().review_entry(id)?.unwrap().problem,
            Some(if tracking_fails {
                ReviewProblem::StorageFailed
            } else {
                ReviewProblem::CreateFailed
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn old_office_and_failed_edit_remain_recoverable() -> anyhow::Result<()> {
    let (_dir, league, id) = fixture()?;
    let fake = Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    *fake.edit_failure.lock().unwrap() = Some(EditFailure::Unavailable);
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    let entry = league.lock().unwrap().review_entry(id)?.unwrap();
    assert_eq!(entry.problem, Some(ReviewProblem::EditFailed));
    assert!(entry.post.is_some());
    league.lock().unwrap().track_review_post(
        id,
        ReviewPost {
            channel_id: 121,
            message_id: 999,
        },
    )?;
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    let entry = league.lock().unwrap().review_entry(id)?.unwrap();
    assert_eq!(entry.problem, Some(ReviewProblem::OldOfficeCleanupFailed));
    assert_eq!(entry.post.unwrap().channel_id, 121);
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    Ok(())
}

#[tokio::test]
async fn terminal_post_is_redacted_even_when_office_is_unverified() -> anyhow::Result<()> {
    let (_dir, league, id) = fixture()?;
    let fake = Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    league
        .lock()
        .unwrap()
        .unassign(find_team("oregon").unwrap())?;
    *fake.verifies.lock().unwrap() = vec![false].into();
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    let posts = fake.posts.lock().unwrap();
    assert_eq!(posts[&1000].content, "Oregon — Assignment ended");
    assert!(posts[&1000].image.is_none());
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    Ok(())
}

#[tokio::test]
async fn missing_existing_post_is_replaced_once() -> anyhow::Result<()> {
    let (_dir, league, id) = fixture()?;
    let fake = Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    league.lock().unwrap().track_review_post(
        id,
        ReviewPost {
            channel_id: 120,
            message_id: 999,
        },
    )?;
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    assert_eq!(
        league
            .lock()
            .unwrap()
            .review_entry(id)?
            .unwrap()
            .post
            .unwrap()
            .message_id,
        1000
    );
    Ok(())
}

#[tokio::test]
async fn missing_new_placeholder_is_not_recreated() -> anyhow::Result<()> {
    let (_dir, league, id) = fixture()?;
    let fake = Fake::default();
    *fake.edit_failure.lock().unwrap() = Some(EditFailure::Missing);
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    let entry = league.lock().unwrap().review_entry(id)?.unwrap();
    assert_eq!(entry.post, None);
    assert_eq!(entry.problem, Some(ReviewProblem::EditFailed));
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    Ok(())
}

#[tokio::test]
async fn terminal_missing_post_is_forgotten_without_replacement() -> anyhow::Result<()> {
    let (dir, league, id) = fixture()?;
    let fake = Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    league.lock().unwrap().track_review_post(
        id,
        ReviewPost {
            channel_id: 121,
            message_id: 999,
        },
    )?;
    league
        .lock()
        .unwrap()
        .unassign(find_team("oregon").unwrap())?;
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NoPostNeeded
    );
    let reopened = League::open(&dir.path().join("league.sqlite3"), 100)?;
    assert_eq!(reopened.review_entry(id)?.unwrap().post, None);
    assert_eq!(*fake.creates.lock().unwrap(), 0);
    Ok(())
}

#[tokio::test]
async fn post_uses_committed_image_and_tracks_before_attachment() -> anyhow::Result<()> {
    let (_dir, league, id) = fixture()?;
    let fake = Fake::default();
    *fake.league.lock().unwrap() = Some(Arc::clone(&league));
    *fake.submission_id.lock().unwrap() = id;
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    let posts = fake.posts.lock().unwrap();
    let post = posts.get(&1000).unwrap();
    assert!(post.content.contains("Oregon — <@201> — 1/2 approvals"));
    assert_eq!(post.image.as_ref().unwrap().bytes, vec![1, 2, 3]);
    Ok(())
}

#[tokio::test]
async fn failed_or_unverified_create_never_attaches() -> anyhow::Result<()> {
    for verification in [vec![true, false], vec![false]] {
        let (_dir, league, id) = fixture()?;
        let fake = Fake::default();
        *fake.verifies.lock().unwrap() = verification.into();
        let gate = tokio::sync::Mutex::new(());
        let delivery = ReviewDelivery {
            league: &league,
            gate: &gate,
            transport: &fake,
            office_id: ChannelId::new(120),
        };
        assert_eq!(
            delivery.project_locked(id, &gate.lock().await).await,
            DeliveryOutcome::NeedsRecovery
        );
        assert_eq!(
            league.lock().unwrap().review_entry(id)?.unwrap().problem,
            Some(ReviewProblem::OfficeUnverified)
        );
        assert!(
            fake.posts
                .lock()
                .unwrap()
                .values()
                .all(|post| post.image.is_none())
        );
    }
    Ok(())
}

#[tokio::test]
async fn failed_problem_write_attempts_storage_failed_marker() -> anyhow::Result<()> {
    let (dir, league, id) = fixture()?;
    rusqlite::Connection::open(dir.path().join("league.sqlite3"))?.execute_batch(
        "CREATE TRIGGER fail_office_problem BEFORE INSERT ON review_delivery
         WHEN NEW.problem = 'office_unverified'
         BEGIN SELECT RAISE(ABORT, 'fail'); END;",
    )?;
    let fake = Fake::default();
    *fake.verifies.lock().unwrap() = vec![false].into();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().problem,
        Some(ReviewProblem::StorageFailed)
    );
    Ok(())
}

#[test]
fn redaction_clears_all_media_and_only_definite_absence_is_missing() -> anyhow::Result<()> {
    let placeholder = serde_json::to_value(review_placeholder())?;
    assert_eq!(placeholder["content"], "Preparing a Review Post.");
    assert!(
        placeholder["attachments"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert!(placeholder["embeds"].as_array().is_none_or(Vec::is_empty));
    assert!(
        placeholder["components"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    assert_eq!(
        placeholder["allowed_mentions"]["parse"],
        serde_json::json!([])
    );
    let payload = serde_json::to_value(review_edit_message(ReviewEdit {
        content: "done".into(),
        image: None,
    }))?;
    assert_eq!(payload["attachments"], serde_json::json!([]));
    assert_eq!(payload["embeds"], serde_json::json!([]));
    assert_eq!(payload["components"], serde_json::json!([]));
    assert!(is_missing_review_post(404, 10008));
    assert!(is_missing_review_post(404, 10003));
    assert!(!is_missing_review_post(403, 50001));
    assert!(!is_missing_review_post(404, -1));
    Ok(())
}
