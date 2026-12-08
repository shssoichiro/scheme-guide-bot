use super::*;
use crate::league::review::StoredImageFormat;
use crate::league::{SubmissionImage, test_support::submission_rows};
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
};

fn approval_fixture(id: i64) -> serde_json::Value {
    use serenity::all::{Member, Message, RoleId, UserId};
    let mut member = Member::default();
    member.user.id = UserId::new(202);
    member.roles = vec![RoleId::new(130)];
    let mut message = Message::default();
    message.id = MessageId::new(1000);
    message.channel_id = ChannelId::new(120);
    serde_json::json!({
        "id": "400", "application_id": "401",
        "data": { "custom_id": format!("scheme:approve:{id}"), "component_type": 2 },
        "guild_id": "100", "channel_id": "120",
        "channel": {"id": "120", "type": 0},
        "member": member, "message": message,
        "token": "test", "version": 1, "locale": "en-US",
        "entitlements": [], "attachment_size_limit": 1024
    })
}

fn approval_ids() -> DiscordIds {
    use serenity::all::{GuildId, RoleId};
    DiscordIds {
        guild_id: GuildId::new(100),
        bot_channel_id: ChannelId::new(110),
        office_channel_id: ChannelId::new(120),
        admin_role_id: RoleId::new(130),
    }
}

#[test]
fn approval_click_requires_current_office_and_role() -> anyhow::Result<()> {
    use serenity::all::ComponentInteraction;
    let ids = approval_ids();
    let valid = approval_fixture(1);
    let interaction: ComponentInteraction = serde_json::from_value(valid.clone())?;
    let click = approval_click(&ids, &interaction).expect("valid control");
    assert_eq!(
        (
            click.submission_id,
            click.post.channel_id,
            click.post.message_id,
            click.reviewer_id
        ),
        (1, 120, 1000, 202)
    );
    let mut invalid = Vec::new();
    for (key, value) in [
        ("guild_id", serde_json::json!("101")),
        ("guild_id", serde_json::Value::Null),
        ("channel", serde_json::json!({"id":"120","type":11})),
        ("channel", serde_json::Value::Null),
        ("member", serde_json::Value::Null),
    ] {
        let mut payload = valid.clone();
        payload[key] = value;
        invalid.push(payload);
    }
    for channel in ["110", "121"] {
        let mut payload = valid.clone();
        payload["channel_id"] = serde_json::json!(channel);
        payload["channel"]["id"] = serde_json::json!(channel);
        payload["message"]["channel_id"] = serde_json::json!(channel);
        invalid.push(payload);
    }
    let mut payload = valid.clone();
    payload["message"]["channel_id"] = serde_json::json!("121");
    invalid.push(payload);
    for permissions in ["0", "8"] {
        let mut payload = valid.clone();
        payload["member"]["roles"] = serde_json::json!([]);
        payload["member"]["permissions"] = serde_json::json!(permissions);
        invalid.push(payload);
    }
    let mut payload = valid.clone();
    payload["data"]["component_type"] = serde_json::json!(3);
    payload["data"]["values"] = serde_json::json!([]);
    invalid.push(payload);
    for suffix in ["0", "-1", "01", "1:2", "9223372036854775808"] {
        let mut payload = valid.clone();
        payload["data"]["custom_id"] = serde_json::json!(format!("scheme:approve:{suffix}"));
        invalid.push(payload);
    }
    for payload in invalid {
        let interaction: ComponentInteraction = serde_json::from_value(payload)?;
        assert!(approval_click(&ids, &interaction).is_err());
    }
    let response = serde_json::to_value(crate::discord::private_message("Denied"))?;
    assert_eq!(response["type"], 4);
    assert_eq!(response["data"]["flags"], 64);
    Ok(())
}

#[tokio::test]
async fn approval_projects_progress_and_keeps_prior_votes_after_role_removal() -> anyhow::Result<()>
{
    let (dir, league, id) = fixture()?;
    rusqlite::Connection::open(dir.path().join("league.sqlite3"))?
        .execute("DELETE FROM submission_approvals", [])?;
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
    let payload = {
        let posts = fake.posts.lock().unwrap();
        let pending = &posts[&1000];
        assert_eq!(
            pending.image.as_ref(),
            Some(&StoredImage {
                bytes: vec![1, 2, 3],
                format: StoredImageFormat::Png,
            })
        );
        serde_json::to_value(review_edit_message(ReviewEdit {
            content: pending.content.clone(),
            image: pending.image.as_ref().map(|image| StoredImage {
                bytes: image.bytes.clone(),
                format: image.format,
            }),
            approve_submission_id: pending.approve_submission_id,
        }))?
    };
    assert_eq!(payload["attachments"][0]["filename"], "scheme-card.png");
    let button = &payload["components"][0]["components"][0];
    assert_eq!(button["type"], 2);
    assert_eq!(button["label"], "Approve");
    assert_eq!(button["custom_id"], format!("scheme:approve:{id}"));
    let post = ReviewPost {
        channel_id: 120,
        message_id: 1000,
    };
    let click = |reviewer_id| ApprovalClick {
        submission_id: id,
        post,
        reviewer_id,
    };
    assert_eq!(
        execute_approve(click(201), &delivery).await?.outcome,
        ApprovalOutcome::SelfApproval
    );
    assert!(fake.dms.lock().unwrap().is_empty());
    assert_eq!(
        execute_approve(click(202), &delivery).await?.outcome,
        ApprovalOutcome::Recorded {
            count: 1,
            threshold: 2
        }
    );
    assert!(fake.dms.lock().unwrap().is_empty());
    assert_eq!(
        fake.posts.lock().unwrap()[&1000].content,
        "Oregon — <@201> — 1/2 approvals"
    );
    assert_eq!(
        execute_approve(click(202), &delivery).await?.outcome,
        ApprovalOutcome::Duplicate
    );
    assert!(fake.dms.lock().unwrap().is_empty());
    let mut removed = approval_fixture(id);
    removed["member"]["roles"] = serde_json::json!([]);
    assert!(approval_click(&approval_ids(), &serde_json::from_value(removed)?).is_err());
    assert_eq!(
        execute_approve(click(203), &delivery).await?.outcome,
        ApprovalOutcome::Approved(DecisionRecipient {
            member_id: 201,
            team_key: "oregon".into()
        })
    );
    assert_eq!(
        execute_approve(click(203), &delivery).await?.outcome,
        ApprovalOutcome::ClosedOrStale
    );
    let dms = fake.dms.lock().unwrap();
    assert_eq!(dms.len(), 1);
    assert_eq!(dms[0].0, 201);
    assert_eq!(dms[0].1["content"], "Oregon — Scheme Submission approved.");
    for field in ["attachments", "embeds"] {
        assert_eq!(dms[0].1[field], serde_json::json!([]));
    }
    assert_eq!(dms[0].1["allowed_mentions"]["parse"], serde_json::json!([]));
    assert_eq!(dms[0].1["flags"], 4);
    drop(dms);
    let closed = &fake.posts.lock().unwrap()[&1000];
    assert!(closed.image.is_none());
    assert_eq!(closed.approve_submission_id, None);
    let payload = serde_json::to_value(review_edit_message(ReviewEdit {
        content: closed.content.clone(),
        image: closed.image.as_ref().map(|image| StoredImage {
            bytes: image.bytes.clone(),
            format: image.format,
        }),
        approve_submission_id: closed.approve_submission_id,
    }))?;
    assert_eq!(payload["content"], "Oregon — Approved (2/2 approvals)");
    for key in ["attachments", "embeds", "components"] {
        assert_eq!(payload[key], serde_json::json!([]));
    }
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    Ok(())
}

#[tokio::test]
async fn failed_approval_edit_keeps_card_and_recovers() -> anyhow::Result<()> {
    use crate::league::review::ActiveSchemeCard;
    let (_dir, league, id) = fixture()?;
    let oregon = find_team("oregon").unwrap();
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
    *fake.edit_failure.lock().unwrap() = Some(EditFailure::Unavailable);
    *fake.dm_failure.lock().unwrap() = Some(DecisionDmFailure::Discord {
        status: 403,
        code: 50007,
    });
    let click = ApprovalClick {
        submission_id: id,
        post: ReviewPost {
            channel_id: 120,
            message_id: 1000,
        },
        reviewer_id: 203,
    };
    let receipt = execute_approve(click, &delivery).await?;
    assert!(matches!(receipt.outcome, ApprovalOutcome::Approved(_)));
    assert!(receipt.needs_recovery);
    assert_eq!(fake.dms.lock().unwrap().len(), 1);
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().problem,
        Some(ReviewProblem::EditFailed)
    );
    assert_eq!(
        league.lock().unwrap().active_scheme_card(oregon)?,
        ActiveSchemeCard::Available(StoredImage {
            bytes: vec![1, 2, 3],
            format: StoredImageFormat::Png
        })
    );
    let summary = delivery.recover_team(oregon).await?;
    assert_eq!((summary.completed, summary.failed), (1, 0));
    assert_eq!(fake.dms.lock().unwrap().len(), 1);
    let posts = fake.posts.lock().unwrap();
    assert!(posts[&1000].image.is_none());
    assert_eq!(posts[&1000].approve_submission_id, None);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn approval_releases_gate_before_timed_out_dm() -> anyhow::Result<()> {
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
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    *fake.pause_dm.lock().unwrap() = Some(entered.clone());
    let approval = execute_approve(
        ApprovalClick {
            submission_id: id,
            post: ReviewPost {
                channel_id: 120,
                message_id: 1000,
            },
            reviewer_id: 203,
        },
        &delivery,
    );
    tokio::pin!(approval);
    tokio::select! {
        _ = &mut approval => panic!("DM did not stall"),
        _ = entered.wait() => {}
    }
    assert!(gate.try_lock().is_ok());
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().status,
        ReviewStatus::Approved
    );
    tokio::time::advance(Duration::from_secs(5)).await;
    assert!(matches!(
        approval.await?.outcome,
        ApprovalOutcome::Approved(_)
    ));
    assert_eq!(fake.dms.lock().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn failed_approval_transaction_does_not_notify() -> anyhow::Result<()> {
    let (dir, league, id) = fixture()?;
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
    rusqlite::Connection::open(dir.path().join("league.sqlite3"))?.execute_batch(
        "CREATE TRIGGER fail_decision BEFORE UPDATE OF status ON scheme_submissions
         WHEN NEW.status = 'approved' BEGIN SELECT RAISE(ABORT, 'failed'); END;",
    )?;
    assert!(
        execute_approve(
            ApprovalClick {
                submission_id: id,
                post: ReviewPost {
                    channel_id: 120,
                    message_id: 1000
                },
                reviewer_id: 203,
            },
            &delivery
        )
        .await
        .is_err()
    );
    assert!(fake.dms.lock().unwrap().is_empty());
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().status,
        ReviewStatus::Pending
    );
    Ok(())
}

#[tokio::test]
async fn decision_dm_rate_limit_does_not_retry() -> anyhow::Result<()> {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let decoy = std::net::TcpListener::bind("127.0.0.1:0")?;
    let decoy_address = decoy.local_addr()?;
    decoy.set_nonblocking(true)?;
    let (finished, stop) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || -> anyhow::Result<(usize, usize)> {
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        let mut count = 0;
        let mut decoy_count = 0;
        while std::time::Instant::now() < deadline {
            match decoy.accept() {
                Ok((mut stream, _)) => {
                    decoy_count += 1;
                    let body = r#"{"message":"wrong client","code":0}"#;
                    write!(
                        stream,
                        "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if stop.try_recv().is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut request = Vec::new();
            let end = loop {
                let mut buf = [0; 4096];
                let n = stream.read(&mut buf)?;
                anyhow::ensure!(n > 0, "request ended before headers");
                request.extend_from_slice(&buf[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = std::str::from_utf8(&request[..end])?.to_owned();
            let length: usize = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap())
                })
                .unwrap_or(0);
            while request.len() < end + length {
                let mut buf = [0; 4096];
                let n = stream.read(&mut buf)?;
                anyhow::ensure!(n > 0, "request ended before body");
                request.extend_from_slice(&buf[..n]);
            }
            let (status, extra, body) = if headers.starts_with("POST /api/v10/users/@me/channels") {
                let channel_body: serde_json::Value =
                    serde_json::from_slice(&request[end..end + length])?;
                assert_eq!(channel_body["recipient_id"], "201");
                let mut user = serenity::all::User::default();
                user.id = serenity::all::UserId::new(201);
                (
                    "200 OK",
                    "",
                    serde_json::json!({"id":"777","type":1,"recipients":[user]}).to_string(),
                )
            } else {
                assert!(headers.starts_with("POST /api/v10/channels/777/messages"));
                count += 1;
                (
                    "429 Too Many Requests",
                    "Retry-After: 0\r\nX-RateLimit-Global: true\r\n",
                    r#"{"message":"rate limited","code":0}"#.to_owned(),
                )
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
                body.len()
            )?;
        }
        Ok((count, decoy_count))
    });
    let mut http = non_retrying_http("test-token", reqwest::Client::builder().no_proxy())?;
    http.proxy = Some(format!("http://{address}"));
    let mut ordinary = non_retrying_http("test-token", reqwest::Client::builder().no_proxy())?;
    ordinary.proxy = Some(format!("http://{decoy_address}"));
    let ids = approval_ids();
    let transport = DiscordReviewTransport {
        http: &ordinary,
        non_retrying_http: &http,
        ids: &ids,
    };
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        transport.send_decision_dm(201, decision_dm_message("oregon", "approved", None)),
    )
    .await;
    let _ = finished.send(());
    let (message_post_count, decoy_count) = server.join().unwrap()?;
    let result = result?;
    assert_eq!(
        result,
        Err(DecisionDmFailure::Discord {
            status: 429,
            code: 0
        })
    );
    assert_eq!(message_post_count, 1);
    assert_eq!(decoy_count, 0);
    Ok(())
}

#[tokio::test]
async fn image_patch_rate_limit_returns_unavailable_without_retry() -> anyhow::Result<()> {
    use std::io::{Read, Write};
    use std::time::Duration;

    let mut http = non_retrying_http("test-token", reqwest::Client::builder().no_proxy())?;
    assert!(
        http.ratelimiter.is_none(),
        "preview requests must bypass Serenity's retrying rate limiter"
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let server = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(connection) => break connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "preview request never reached loopback"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("loopback accept failed: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = [0; 8192];
        stream.read(&mut request).unwrap();
        let body = r#"{"message":"rate limited","code":0}"#;
        write!(
            stream,
            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nRetry-After: 60\r\nX-RateLimit-Global: true\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        ).unwrap();
    });
    http.proxy = Some(format!("http://{address}"));
    let mut ordinary = non_retrying_http("test-token", reqwest::Client::builder().no_proxy())?;
    ordinary.proxy = Some("http://127.0.0.1:1".into());
    let ids = crate::discord::DiscordIds {
        guild_id: serenity::all::GuildId::new(100),
        bot_channel_id: ChannelId::new(110),
        office_channel_id: ChannelId::new(120),
        admin_role_id: serenity::all::RoleId::new(130),
    };
    let transport = DiscordReviewTransport {
        http: &ordinary,
        non_retrying_http: &http,
        ids: &ids,
    };
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        transport.edit(
            ReviewPost {
                channel_id: 120,
                message_id: 999,
            },
            ReviewEdit {
                content: "preview".into(),
                image: Some(StoredImage {
                    bytes: vec![1, 2, 3],
                    format: StoredImageFormat::Png,
                }),
                approve_submission_id: None,
            },
        ),
    )
    .await;
    server.join().unwrap();
    assert_eq!(result?, Err(EditFailure::Unavailable));
    Ok(())
}

#[tokio::test]
async fn image_patch_with_unusable_success_response_is_unconfirmed() -> anyhow::Result<()> {
    assert_eq!(
        image_patch_response("200 OK", "{}").await?,
        Err(EditFailure::Unconfirmed)
    );
    Ok(())
}

#[tokio::test]
async fn image_patch_with_gateway_timeout_is_unconfirmed() -> anyhow::Result<()> {
    assert_eq!(
        image_patch_response(
            "504 Gateway Timeout",
            r#"{"message":"Gateway Timeout","code":0}"#
        )
        .await?,
        Err(EditFailure::Unconfirmed)
    );
    Ok(())
}

async fn image_patch_response(
    status: &'static str,
    body: &'static str,
) -> anyhow::Result<Result<(), EditFailure>> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = Vec::new();
        let end = loop {
            let mut buf = [0; 4096];
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buf[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let length: usize = std::str::from_utf8(&request[..end])
            .unwrap()
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap();
        while request.len() < end + length {
            let mut buf = [0; 4096];
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0);
            request.extend_from_slice(&buf[..n]);
        }
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        )
        .unwrap();
    });
    let mut http = non_retrying_http("test-token", reqwest::Client::builder().no_proxy())?;
    http.proxy = Some(format!("http://{address}"));
    let ids = approval_ids();
    let transport = DiscordReviewTransport {
        http: &http,
        non_retrying_http: &http,
        ids: &ids,
    };
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        transport.edit(
            ReviewPost {
                channel_id: 120,
                message_id: 999,
            },
            ReviewEdit {
                content: "preview".into(),
                image: Some(StoredImage {
                    bytes: vec![1],
                    format: StoredImageFormat::Png,
                }),
                approve_submission_id: Some(1),
            },
        ),
    )
    .await?;
    server.join().unwrap();
    Ok(result)
}

#[derive(Default)]
pub(crate) struct Fake {
    pub(crate) dms: Mutex<Vec<(u64, serde_json::Value)>>,
    pub(crate) dm_failure: Mutex<Option<DecisionDmFailure>>,
    pause_dm: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    pub(crate) posts: Mutex<HashMap<u64, ReviewEdit>>,
    pub(crate) verifies: Mutex<VecDeque<bool>>,
    pub(crate) create_fails: Mutex<bool>,
    pub(crate) edit_failure: Mutex<Option<EditFailure>>,
    pub(crate) league: Mutex<Option<Arc<Mutex<League>>>>,
    pub(crate) submission_id: Mutex<i64>,
    pub(crate) creates: Mutex<usize>,
    pub(crate) verify_calls: Mutex<usize>,
    pub(crate) edit_calls: Mutex<usize>,
    pub(crate) channel_id: Mutex<Option<u64>>,
    pub(crate) pause_preview: Mutex<Option<(Arc<tokio::sync::Barrier>, Arc<tokio::sync::Barrier>)>>,
    late_preview: Mutex<Option<ReviewEdit>>,
    delay_preview: Mutex<bool>,
}

#[async_trait]
impl ReviewTransport for Fake {
    async fn send_decision_dm(
        &self,
        recipient_id: u64,
        message: CreateMessage,
    ) -> Result<(), DecisionDmFailure> {
        self.dms
            .lock()
            .unwrap()
            .push((recipient_id, serde_json::to_value(message).unwrap()));
        let pause = self.pause_dm.lock().unwrap().take();
        if let Some(entered) = pause {
            entered.wait().await;
            return std::future::pending().await;
        }
        match self.dm_failure.lock().unwrap().take() {
            Some(failure) => Err(failure),
            None => Ok(()),
        }
    }
    async fn verify_office(&self) -> bool {
        *self.verify_calls.lock().unwrap() += 1;
        self.verifies.lock().unwrap().pop_front().unwrap_or(true)
    }
    async fn create_placeholder(&self) -> Option<ReviewPost> {
        let mut creates = self.creates.lock().unwrap();
        let id = 1000 + *creates as u64;
        *creates += 1;
        let mut posts = self.posts.lock().unwrap();
        posts.insert(
            id,
            ReviewEdit {
                content: "Preparing a Review Post.".into(),
                image: None,
                approve_submission_id: None,
            },
        );
        (!*self.create_fails.lock().unwrap()).then_some(ReviewPost {
            channel_id: self.channel_id.lock().unwrap().unwrap_or(120),
            message_id: id,
        })
    }
    async fn edit(&self, post: ReviewPost, change: ReviewEdit) -> Result<(), EditFailure> {
        *self.edit_calls.lock().unwrap() += 1;
        if change.image.is_some() && std::mem::take(&mut *self.delay_preview.lock().unwrap()) {
            *self.late_preview.lock().unwrap() = Some(change);
            return std::future::pending().await;
        }
        let pause = if change.image.is_some() {
            self.pause_preview.lock().unwrap().take()
        } else {
            None
        };
        if let Some((entered, release)) = pause {
            entered.wait().await;
            release.wait().await;
        }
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

#[tokio::test(start_paused = true)]
async fn late_preview_after_approval_remains_recoverable_after_reopen() -> anyhow::Result<()> {
    use crate::league::review::ActiveSchemeCard;
    let (dir, league, id) = fixture()?;
    let fake = Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    *fake.delay_preview.lock().unwrap() = true;
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    let post = league
        .lock()
        .unwrap()
        .review_entry(id)?
        .unwrap()
        .post
        .unwrap();
    let click = ApprovalClick {
        submission_id: id,
        post,
        reviewer_id: 203,
    };
    assert!(matches!(
        execute_approve(click, &delivery).await?.outcome,
        ApprovalOutcome::Approved(_)
    ));
    assert!(fake.posts.lock().unwrap()[&post.message_id].image.is_none());
    let late = fake.late_preview.lock().unwrap().take().unwrap();
    fake.posts.lock().unwrap().insert(post.message_id, late);
    assert_eq!(
        execute_approve(click, &delivery).await?.outcome,
        ApprovalOutcome::ClosedOrStale
    );
    drop(delivery);
    drop(league);
    let league = Arc::new(Mutex::new(League::open(
        &dir.path().join("league.sqlite3"),
        100,
    )?));
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let team = find_team("oregon").unwrap();
    assert_eq!(league.lock().unwrap().review_queue(Some(team))?.len(), 1);
    delivery.recover_team(team).await?;
    let posts = fake.posts.lock().unwrap();
    assert!(posts[&post.message_id].image.is_none());
    assert_eq!(posts[&post.message_id].approve_submission_id, None);
    drop(posts);
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().problem,
        Some(ReviewProblem::EditUnconfirmed)
    );
    assert_eq!(
        league.lock().unwrap().active_scheme_card(team)?,
        ActiveSchemeCard::Available(StoredImage {
            bytes: vec![1, 2, 3],
            format: StoredImageFormat::Png
        })
    );
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn uncertain_preview_survives_pending_retry_and_office_move_until_missing()
-> anyhow::Result<()> {
    let (_dir, league, id) = fixture()?;
    let fake = Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    *fake.delay_preview.lock().unwrap() = true;
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    let post = league
        .lock()
        .unwrap()
        .review_entry(id)?
        .unwrap()
        .post
        .unwrap();
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().problem,
        Some(ReviewProblem::EditUnconfirmed)
    );
    *fake.verifies.lock().unwrap() = vec![false].into();
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().problem,
        Some(ReviewProblem::EditUnconfirmed)
    );
    let moved = ReviewDelivery {
        office_id: ChannelId::new(121),
        ..delivery
    };
    *fake.channel_id.lock().unwrap() = Some(121);
    assert_eq!(
        moved.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().post,
        Some(post)
    );
    assert_eq!(
        fake.posts.lock().unwrap()[&post.message_id].content,
        "Oregon — Review Post needs cleanup before it can move to the current League Office."
    );
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    fake.posts.lock().unwrap().remove(&post.message_id);
    assert_eq!(
        moved.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    let entry = league.lock().unwrap().review_entry(id)?.unwrap();
    assert_eq!(entry.post.unwrap().channel_id, 121);
    assert_eq!(entry.problem, None);
    Ok(())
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

#[tokio::test(start_paused = true)]
async fn recovery_defers_unvisited_obligations_after_batch_deadline() -> anyhow::Result<()> {
    struct Slow;
    #[async_trait]
    impl ReviewTransport for Slow {
        async fn send_decision_dm(
            &self,
            _: u64,
            _: CreateMessage,
        ) -> Result<(), DecisionDmFailure> {
            panic!("recovery must not send decision DMs")
        }
        async fn verify_office(&self) -> bool {
            true
        }
        async fn create_placeholder(&self) -> Option<ReviewPost> {
            None
        }
        async fn edit(&self, _: ReviewPost, _: ReviewEdit) -> Result<(), EditFailure> {
            tokio::time::advance(std::time::Duration::from_secs(16)).await;
            Err(EditFailure::Unavailable)
        }
    }
    let (dir, league, first) = fixture()?;
    let team = find_team("oregon").unwrap();
    let post = ReviewPost {
        channel_id: 120,
        message_id: 999,
    };
    {
        let mut db = league.lock().unwrap();
        db.track_review_post(first, post)?;
        let assignment = db.current_assignment_for(team, 201)?.unwrap();
        db.accept_submission(
            team,
            assignment,
            201,
            302,
            &SubmissionImage { bytes: vec![4] },
        )?;
    }
    let second = submission_rows(&dir.path().join("league.sqlite3"))?[1].id;
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &Slow,
        office_id: ChannelId::new(120),
    };
    let result = delivery.recover_team(team).await?;
    assert_eq!(
        (result.completed, result.failed, result.deferred),
        (0, 1, 1)
    );
    let db = league.lock().unwrap();
    assert_eq!(db.review_entry(first)?.unwrap().post, Some(post));
    let untouched = db.review_entry(second)?.unwrap();
    assert_eq!((untouched.post, untouched.problem), (None, None));
    assert!(gate.try_lock().is_ok());
    Ok(())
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
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    let old_post = entry.post.unwrap();
    *fake.channel_id.lock().unwrap() = Some(121);
    let delivery = ReviewDelivery {
        office_id: ChannelId::new(121),
        ..delivery
    };
    *fake.edit_failure.lock().unwrap() = Some(EditFailure::Unavailable);
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::NeedsRecovery
    );
    let entry = league.lock().unwrap().review_entry(id)?.unwrap();
    assert_eq!(entry.problem, Some(ReviewProblem::OldOfficeCleanupFailed));
    assert_eq!(entry.post, Some(old_post));
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    let posts = fake.posts.lock().unwrap();
    assert_eq!(
        posts[&old_post.message_id].content,
        "Oregon — Review moved to the current League Office."
    );
    assert!(posts[&old_post.message_id].image.is_none());
    assert_eq!(*fake.creates.lock().unwrap(), 2);
    assert_eq!(
        league
            .lock()
            .unwrap()
            .review_entry(id)?
            .unwrap()
            .post
            .unwrap()
            .channel_id,
        121
    );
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
        approve_submission_id: None,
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

#[tokio::test]
async fn recovery_reuses_tracked_post_after_reopening_and_preserves_votes() -> anyhow::Result<()> {
    let (dir, league, id) = fixture()?;
    let path = dir.path().join("league.sqlite3");
    let fake = Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    {
        let mut db = league.lock().unwrap();
        let texas = find_team("texas").unwrap();
        db.assign(texas, 204)?;
        let assignment = db.current_assignment_for(texas, 204)?.unwrap();
        db.accept_submission(
            texas,
            assignment,
            204,
            304,
            &SubmissionImage { bytes: vec![7] },
        )?;
    }
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    let original = league.lock().unwrap().review_entry(id)?.unwrap().post;
    let before = submission_rows(&path)?;
    let conn = rusqlite::Connection::open(&path)?;
    let votes: Vec<(String, i64)> = conn
        .prepare("SELECT admin_id, approved_at FROM submission_approvals ORDER BY admin_id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    conn.execute("UPDATE league_settings SET approval_threshold = 1", [])?;
    drop(delivery);
    drop(league);
    let league = Arc::new(Mutex::new(League::open(&path, 100)?));
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    *fake.edit_failure.lock().unwrap() = Some(EditFailure::Unavailable);
    let summary = delivery.recover_team(find_team("oregon").unwrap()).await?;
    assert_eq!((summary.completed, summary.failed), (0, 1));
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().post,
        original
    );
    assert_eq!(*fake.creates.lock().unwrap(), 1);
    let summary = delivery.recover_team(find_team("oregon").unwrap()).await?;
    assert_eq!((summary.completed, summary.failed), (1, 0));
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().post,
        original
    );
    fake.posts
        .lock()
        .unwrap()
        .remove(&original.unwrap().message_id);
    let summary = delivery.recover_team(find_team("oregon").unwrap()).await?;
    assert_eq!((summary.completed, summary.failed), (1, 0));
    assert_ne!(
        league.lock().unwrap().review_entry(id)?.unwrap().post,
        original
    );
    assert_eq!(*fake.creates.lock().unwrap(), 2);
    let texas = league
        .lock()
        .unwrap()
        .review_queue(Some(find_team("texas").unwrap()))?;
    assert_eq!(texas.len(), 1);
    assert_eq!(texas[0].post, None);
    let entry = league.lock().unwrap().review_entry(id)?.unwrap();
    assert_eq!((entry.approval_count, entry.approval_threshold), (1, 2));
    assert_eq!(submission_rows(&path)?, before);
    let after: Vec<(String, i64)> = conn
        .prepare("SELECT admin_id, approved_at FROM submission_approvals ORDER BY admin_id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(votes, after);
    Ok(())
}

#[tokio::test]
async fn terminal_cleanup_is_recoverable_after_restart_and_never_recreates() -> anyhow::Result<()> {
    for deleted in [false, true] {
        let (dir, league, id) = fixture()?;
        let path = dir.path().join("league.sqlite3");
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
        let post = league
            .lock()
            .unwrap()
            .review_entry(id)?
            .unwrap()
            .post
            .unwrap();
        league
            .lock()
            .unwrap()
            .unassign(find_team("oregon").unwrap())?;
        drop(delivery);
        drop(league);
        let league = Arc::new(Mutex::new(League::open(&path, 100)?));
        let delivery = ReviewDelivery {
            league: &league,
            gate: &gate,
            transport: &fake,
            office_id: ChannelId::new(120),
        };
        let queue = league.lock().unwrap().review_queue(None)?;
        assert!(
            crate::discord::review_pages(&queue, ChannelId::new(120))[0].contains("Cleanup needed")
        );
        *fake.edit_failure.lock().unwrap() = Some(EditFailure::Unavailable);
        assert_eq!(
            delivery
                .recover_team(find_team("oregon").unwrap())
                .await?
                .failed,
            1
        );
        assert_eq!(
            league.lock().unwrap().review_entry(id)?.unwrap().problem,
            Some(ReviewProblem::EditFailed)
        );
        drop(delivery);
        drop(league);
        if deleted {
            fake.posts.lock().unwrap().remove(&post.message_id);
        }
        let league = Arc::new(Mutex::new(League::open(&path, 100)?));
        let delivery = ReviewDelivery {
            league: &league,
            gate: &gate,
            transport: &fake,
            office_id: ChannelId::new(120),
        };
        let result = delivery.recover_team(find_team("oregon").unwrap()).await?;
        assert_eq!((result.completed, result.failed), (1, 0));
        assert!(league.lock().unwrap().review_queue(None)?.is_empty());
        assert_eq!(*fake.creates.lock().unwrap(), 1);
        if !deleted {
            let posts = fake.posts.lock().unwrap();
            assert_eq!(posts[&post.message_id].content, "Oregon — Assignment ended");
            assert!(posts[&post.message_id].image.is_none());
        }
    }
    Ok(())
}

#[tokio::test]
async fn recovery_and_handoff_do_not_reattach_after_redaction() -> anyhow::Result<()> {
    use crate::discord::{DiscordIds, StaffAction, StaffContext, StaffReply, execute_staff};
    use serenity::all::{ChannelType, GuildId, RoleId};
    use std::time::Duration;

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
    let post = league
        .lock()
        .unwrap()
        .review_entry(id)?
        .unwrap()
        .post
        .unwrap();
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    *fake.pause_preview.lock().unwrap() = Some((entered.clone(), release.clone()));
    let recover = delivery.recover_team(find_team("oregon").unwrap());
    tokio::pin!(recover);
    tokio::select! {
        _ = &mut recover => panic!("recovery exited before the preview barrier"),
        result = tokio::time::timeout(Duration::from_secs(5), entered.wait()) => {
            result.expect("recovery did not reach the preview barrier");
        }
    }
    assert!(gate.try_lock().is_err());
    let ids = DiscordIds {
        guild_id: GuildId::new(100),
        bot_channel_id: ChannelId::new(110),
        office_channel_id: ChannelId::new(120),
        admin_role_id: RoleId::new(130),
    };
    let roles = [ids.admin_role_id];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    let handoff = execute_staff(
        &ids,
        staff,
        StaffAction::Unassign { team_key: "oregon" },
        &delivery,
        |_, _| async { panic!("unassign must not look up members") },
    );
    tokio::pin!(handoff);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), &mut handoff)
            .await
            .is_err(),
        "handoff completed while the preview was blocked"
    );
    let (recovered, _) = tokio::join!(&mut recover, release.wait());
    assert_eq!(recovered?.failed, 0);
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), &mut handoff).await??,
        StaffReply::Unassign(crate::league::UnassignOutcome::Unassigned {
            closed_submission_id: Some(_)
        })
    ));
    assert_eq!(
        league.lock().unwrap().review_entry(id)?.unwrap().post,
        Some(post)
    );
    let posts = fake.posts.lock().unwrap();
    assert_eq!(posts[&post.message_id].content, "Oregon — Assignment ended");
    assert!(posts[&post.message_id].image.is_none());
    Ok(())
}
