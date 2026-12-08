use super::attachment::scheme_card_attachment;
use super::lookup::*;
use super::submission::*;
use super::*;
use crate::league::review::{StoredImage, StoredImageFormat};
use crate::league::test_support::{assignment_rows, submission_rows};
use crate::league::{LastSubmissionDateRow, SubmissionImage, UploadOutcome};
use serde_json::json;
use serenity::all::{
    ChannelId, ChannelType, GuildChannel, GuildId, Member, PartialGuild, PermissionOverwrite,
    PermissionOverwriteType, Permissions, Role, RoleId, UserId,
};
use std::{
    future::ready,
    sync::{Arc, Mutex},
};

fn ids() -> DiscordIds {
    DiscordIds {
        guild_id: GuildId::new(100),
        bot_channel_id: ChannelId::new(110),
        office_channel_id: ChannelId::new(120),
        admin_role_id: RoleId::new(130),
    }
}

#[test]
fn startup_requires_configured_text_channels_staff_role_and_permissions() -> anyhow::Result<()> {
    let ids = ids();
    let mut guild: PartialGuild = serde_json::from_value(json!({
        "id": "100", "name": "Test League", "owner_id": "200",
        "verification_level": 0, "default_message_notifications": 0,
        "explicit_content_filter": 0, "roles": [], "emojis": [], "features": [],
        "mfa_level": 0, "system_channel_flags": 0, "premium_tier": 0,
        "preferred_locale": "en-US", "nsfw_level": 0, "stickers": [],
        "premium_progress_bar_enabled": false
    }))?;
    let everyone_id = RoleId::new(100);
    let mut everyone = Role::default();
    everyone.id = everyone_id;
    everyone.guild_id = ids.guild_id;
    everyone.permissions = Permissions::VIEW_CHANNEL
        | Permissions::SEND_MESSAGES
        | Permissions::ATTACH_FILES
        | Permissions::USE_APPLICATION_COMMANDS;
    let mut admin = Role::default();
    admin.id = ids.admin_role_id;
    admin.guild_id = ids.guild_id;
    guild.roles.insert(everyone_id, everyone);
    guild.roles.insert(admin.id, admin);
    let mut bot = Member::default();
    bot.guild_id = ids.guild_id;
    bot.user.id = UserId::new(210);
    bot.user.bot = true;
    let mut chat = GuildChannel::default();
    chat.id = ids.bot_channel_id;
    chat.guild_id = ids.guild_id;
    chat.kind = ChannelType::Text;
    let mut office = chat.clone();
    office.id = ids.office_channel_id;
    office.permission_overwrites = vec![
        PermissionOverwrite {
            kind: PermissionOverwriteType::Role(everyone_id),
            deny: Permissions::VIEW_CHANNEL,
            allow: Permissions::empty(),
        },
        PermissionOverwrite {
            kind: PermissionOverwriteType::Role(ids.admin_role_id),
            deny: Permissions::empty(),
            allow: Permissions::VIEW_CHANNEL,
        },
        PermissionOverwrite {
            kind: PermissionOverwriteType::Member(bot.user.id),
            deny: Permissions::empty(),
            allow: Permissions::VIEW_CHANNEL,
        },
    ];
    check_setup(&ids, &guild, &bot, &chat, &office)?;

    let mut bot_role_guild = guild.clone();
    let admin = bot_role_guild
        .roles
        .get_mut(&ids.admin_role_id)
        .expect("fixture has a League Admin role");
    admin.managed = true;
    admin.tags.bot_id = Some(bot.user.id);
    let mut bot_with_role = bot.clone();
    bot_with_role.roles.push(ids.admin_role_id);
    assert!(
        check_setup(&ids, &bot_role_guild, &bot_with_role, &chat, &office).is_err(),
        "a bot-only role cannot authorize a human League Admin"
    );

    let duplicate_ids = DiscordIds {
        bot_channel_id: office.id,
        ..ids
    };
    assert!(check_setup(&duplicate_ids, &guild, &bot, &office, &office).is_err());
    let everyone_as_admin = DiscordIds {
        admin_role_id: everyone_id,
        ..ids
    };
    assert!(check_setup(&everyone_as_admin, &guild, &bot, &chat, &office).is_err());

    let mut wrong_office = office.clone();
    wrong_office.guild_id = GuildId::new(101);
    assert!(check_setup(&ids, &guild, &bot, &chat, &wrong_office).is_err());
    wrong_office.guild_id = ids.guild_id;
    wrong_office.kind = ChannelType::PublicThread;
    assert!(check_setup(&ids, &guild, &bot, &chat, &wrong_office).is_err());

    let mut open_office = office.clone();
    open_office.permission_overwrites.remove(0);
    assert!(check_setup(&ids, &guild, &bot, &chat, &open_office).is_err());
    let mut extra_grant = office.clone();
    extra_grant.permission_overwrites.push(PermissionOverwrite {
        kind: PermissionOverwriteType::Role(RoleId::new(131)),
        deny: Permissions::empty(),
        allow: Permissions::VIEW_CHANNEL,
    });
    assert!(check_setup(&ids, &guild, &bot, &chat, &extra_grant).is_err());
    let mut no_bot_send = office.clone();
    no_bot_send.permission_overwrites[2].deny = Permissions::SEND_MESSAGES;
    assert!(check_setup(&ids, &guild, &bot, &chat, &no_bot_send).is_err());
    let mut no_bot_attach = office.clone();
    no_bot_attach.permission_overwrites[2].deny = Permissions::ATTACH_FILES;
    assert!(check_setup(&ids, &guild, &bot, &chat, &no_bot_attach).is_err());
    let mut extra_member = office.clone();
    extra_member
        .permission_overwrites
        .push(PermissionOverwrite {
            kind: PermissionOverwriteType::Member(UserId::new(211)),
            deny: Permissions::empty(),
            allow: Permissions::VIEW_CHANNEL,
        });
    assert!(check_setup(&ids, &guild, &bot, &chat, &extra_member).is_err());
    let mut managed_guild = guild.clone();
    let mut managed = Role::default();
    managed.id = RoleId::new(132);
    managed.guild_id = ids.guild_id;
    managed.managed = true;
    managed.tags.bot_id = Some(bot.user.id);
    managed_guild.roles.insert(managed.id, managed);
    let mut managed_office = office.clone();
    managed_office
        .permission_overwrites
        .push(PermissionOverwrite {
            kind: PermissionOverwriteType::Role(RoleId::new(132)),
            deny: Permissions::empty(),
            allow: Permissions::VIEW_CHANNEL,
        });
    check_setup(&ids, &managed_guild, &bot, &chat, &managed_office)?;
    let mut no_staff_commands = office.clone();
    no_staff_commands.permission_overwrites[1].deny = Permissions::USE_APPLICATION_COMMANDS;
    assert!(check_setup(&ids, &guild, &bot, &chat, &no_staff_commands).is_err());

    guild.roles.remove(&ids.admin_role_id);
    assert!(check_setup(&ids, &guild, &bot, &chat, &office).is_err());
    Ok(())
}

#[tokio::test]
async fn staff_commands_and_autocomplete_require_reported_text_office() -> anyhow::Result<()> {
    let (dir, store, id) = review::tests::fixture()?;
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    assert_eq!(
        delivery.project_locked(id, &gate.lock().await).await,
        DeliveryOutcome::Updated
    );
    let ids = ids();
    let roles = [ids.admin_role_id];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    let before = assignment_rows(&dir.path().join("league.sqlite3"))?;
    let action = StaffAction::Unassign { team_key: "oregon" };
    let no_lookup = |_, _| async { panic!("unassign must not look up members") };
    for channel in [
        Some((ids.office_channel_id, ChannelType::News)),
        Some((ChannelId::new(121), ChannelType::Text)),
        None,
    ] {
        let denied = StaffContext { channel, ..staff };
        assert_eq!(
            execute_staff(&ids, denied, action, &delivery, no_lookup).await?,
            StaffReply::Denied
        );
        assert!(staff_choices(&ids, denied, "oregon").is_empty());
        assert_eq!(assignment_rows(&dir.path().join("league.sqlite3"))?, before);
    }
    assert!(!staff_choices(&ids, staff, "oregon").is_empty());
    *fake.verifies.lock().unwrap() = vec![false].into();
    assert!(matches!(
        execute_staff(&ids, staff, action, &delivery, no_lookup).await?,
        StaffReply::Unassign(UnassignOutcome::Unassigned {
            closed_submission_id: Some(_)
        })
    ));
    let posts = fake.posts.lock().unwrap();
    assert_eq!(posts[&1000].content, "Oregon — Assignment ended");
    assert!(posts[&1000].image.is_none());
    Ok(())
}

#[tokio::test]
async fn office_commands_write_only_when_authorized_and_valid() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let store = Arc::new(Mutex::new(League::open(&path, 100)?));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let ids = ids();
    let roles = [ids.admin_role_id];
    let administrator_only = [RoleId::new(131)];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    let initial_rows = assignment_rows(&path)?;
    let assign = StaffAction::Assign {
        team_key: "oregon",
        member_id: UserId::new(201),
    };
    let no_lookup = |_: GuildId, _: UserId| -> std::future::Ready<MemberStatus> {
        panic!("a rejected or unassign command must not look up a target member")
    };
    for denied in [
        StaffContext {
            guild_id: Some(GuildId::new(101)),
            ..staff
        },
        StaffContext {
            guild_id: None,
            ..staff
        },
        StaffContext {
            channel_id: ids.bot_channel_id,
            ..staff
        },
        StaffContext {
            channel_id: ChannelId::new(121),
            ..staff
        },
        StaffContext {
            role_ids: None,
            ..staff
        },
        StaffContext {
            role_ids: Some(&[]),
            ..staff
        },
        StaffContext {
            role_ids: Some(&administrator_only),
            ..staff
        },
    ] {
        assert_eq!(
            execute_staff(&ids, denied, assign, &delivery, no_lookup).await?,
            StaffReply::Denied,
        );
        assert!(staff_choices(&ids, denied, "").is_empty());
        assert_eq!(assignment_rows(&path)?, initial_rows);
    }
    assert_eq!(staff_choices(&ids, staff, "").len(), 25);
    assert_eq!(
        execute_staff(
            &ids,
            staff,
            StaffAction::Assign {
                team_key: "fake-key",
                member_id: UserId::new(201)
            },
            &delivery,
            no_lookup
        )
        .await?,
        StaffReply::UnknownTeam,
    );
    assert_eq!(assignment_rows(&path)?, initial_rows);

    for (status, expected) in [
        (MemberStatus::NotCurrentHuman, StaffReply::NotCurrentHuman),
        (
            MemberStatus::Unavailable,
            StaffReply::MemberLookupUnavailable,
        ),
    ] {
        let reply = execute_staff(&ids, staff, assign, &delivery, |guild, user| {
            assert_eq!(guild, ids.guild_id);
            assert_eq!(user, UserId::new(201));
            ready(status)
        })
        .await?;
        assert_eq!(reply, expected);
        assert_eq!(assignment_rows(&path)?, initial_rows);
    }

    let human = |_, _| ready(MemberStatus::Human);
    assert_eq!(
        execute_staff(&ids, staff, assign, &delivery, human).await?,
        StaffReply::Assign(AssignOutcome::Assigned)
    );
    let assigned_rows = assignment_rows(&path)?;
    assert_eq!(assigned_rows.len(), 1);
    assert_eq!(assigned_rows[0].member_id, 201);
    let unassign = StaffAction::Unassign { team_key: "oregon" };
    let removed = StaffContext {
        role_ids: Some(&[]),
        ..staff
    };
    assert_eq!(
        execute_staff(&ids, removed, unassign, &delivery, no_lookup).await?,
        StaffReply::Denied
    );
    assert_eq!(assignment_rows(&path)?, assigned_rows);
    drop(store);

    let store = Arc::new(Mutex::new(League::open(&path, 100)?));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let moved = DiscordIds {
        office_channel_id: ChannelId::new(122),
        ..ids
    };
    let new_office = StaffContext {
        channel_id: moved.office_channel_id,
        channel: Some((moved.office_channel_id, ChannelType::Text)),
        ..staff
    };
    assert_eq!(
        execute_staff(&moved, staff, unassign, &delivery, no_lookup).await?,
        StaffReply::Denied
    );
    let challenger = StaffAction::Assign {
        team_key: "oregon",
        member_id: UserId::new(202),
    };
    assert_eq!(
        execute_staff(&moved, new_office, challenger, &delivery, human).await?,
        StaffReply::Assign(AssignOutcome::Occupied)
    );
    assert_eq!(assignment_rows(&path)?, assigned_rows);
    assert_eq!(
        execute_staff(&moved, new_office, unassign, &delivery, no_lookup).await?,
        StaffReply::Unassign(UnassignOutcome::Unassigned {
            closed_submission_id: None
        })
    );
    assert!(assignment_rows(&path)?[0].ended_at.is_some());
    Ok(())
}

#[tokio::test]
async fn office_approvals_require_current_staff_and_a_positive_count() -> anyhow::Result<()> {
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
    let initial_rows = submission_rows(&path)?;
    let store = Arc::new(Mutex::new(league));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let ids = ids();
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ids.office_channel_id,
    };
    let roles = [ids.admin_role_id];
    let administrator_only = [RoleId::new(131)];
    let old_office = ChannelId::new(121);
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    let call = |context, action| {
        execute_staff(&ids, context, action, &delivery, |_, _| async {
            panic!("approvals must not look up a target member")
        })
    };
    let show = StaffAction::Approvals { count: None };
    let set = |count| StaffAction::Approvals { count: Some(count) };

    assert_eq!(call(staff, show).await?.message(), "Approval Threshold: 1.");
    for count in [4_294_967_296_i64, 2, 2] {
        assert_eq!(
            call(staff, set(count)).await?,
            StaffReply::ApprovalThreshold(count)
        );
        assert_eq!(
            call(staff, show).await?,
            StaffReply::ApprovalThreshold(count)
        );
    }
    for context in [
        StaffContext {
            guild_id: None,
            ..staff
        },
        StaffContext {
            guild_id: Some(GuildId::new(101)),
            ..staff
        },
        StaffContext {
            role_ids: None,
            ..staff
        },
        StaffContext {
            role_ids: Some(&[]),
            ..staff
        },
        StaffContext {
            role_ids: Some(&administrator_only),
            ..staff
        },
        StaffContext {
            channel_id: ids.bot_channel_id,
            ..staff
        },
        StaffContext {
            channel_id: old_office,
            channel: Some((old_office, ChannelType::Text)),
            ..staff
        },
        StaffContext {
            channel: Some((ids.office_channel_id, ChannelType::PublicThread)),
            ..staff
        },
        StaffContext {
            channel: None,
            ..staff
        },
    ] {
        assert_eq!(call(context, show).await?, StaffReply::Denied);
        assert_eq!(call(context, set(1)).await?, StaffReply::Denied);
    }
    for count in [0, -1] {
        assert_eq!(
            call(staff, set(count)).await?,
            StaffReply::InvalidApprovalThreshold
        );
    }
    assert_eq!(call(staff, show).await?.message(), "Approval Threshold: 2.");

    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(
        "CREATE TRIGGER reject_threshold_update BEFORE UPDATE OF approval_threshold ON league_settings
         BEGIN SELECT RAISE(ABORT, 'test write failure'); END;",
    )?;
    assert!(call(staff, set(3)).await.is_err());
    assert_eq!(call(staff, show).await?, StaffReply::ApprovalThreshold(2));
    assert_eq!(submission_rows(&path)?, initial_rows);
    assert_eq!(
        (
            *fake.creates.lock().unwrap(),
            *fake.edit_calls.lock().unwrap(),
            *fake.verify_calls.lock().unwrap()
        ),
        (0, 0, 0)
    );
    Ok(())
}

#[test]
fn guild_command_exposes_assignment_and_pending_review() -> anyhow::Result<()> {
    let command = serde_json::to_value(league_command())?;
    assert_eq!(command["name"], "league");
    let options = command["options"]
        .as_array()
        .expect("league has subcommands");
    assert_eq!(options.len(), 5);
    for (option, command, count) in [(&options[0], "assign", 2), (&options[1], "unassign", 1)] {
        assert_eq!(option["name"], command);
        assert_eq!(option["type"], 1);
        assert_eq!(option["options"].as_array().map(Vec::len), Some(count));
        let team = &option["options"][0];
        assert_eq!(team["name"], "team");
        assert_eq!(team["type"], 3);
        assert_eq!(team["required"], true);
        assert_eq!(team["autocomplete"], true);
    }
    let member = &options[0]["options"][1];
    assert_eq!(member["name"], "member");
    assert_eq!(member["type"], 6);
    assert_eq!(member["required"], true);
    assert_eq!(options[2]["name"], "review");
    assert_eq!(options[2]["type"], 1);
    let review_team = &options[2]["options"][0];
    assert_eq!(review_team["name"], "team");
    assert_eq!(review_team["required"], false);
    assert_eq!(review_team["autocomplete"], true);
    let review: CommandData = serde_json::from_value(json!({
        "id": "1", "name": "league", "type": 1,
        "options": [{"name": "review", "type": 1, "options": []}]
    }))?;
    assert!(matches!(
        staff_action(&review),
        Some(StaffAction::Review { team_key: None })
    ));
    assert!(league_options(&review).is_some());
    let filtered: CommandData = serde_json::from_value(json!({
        "id": "1", "name": "league", "type": 1,
        "options": [{"name": "review", "type": 1, "options": [
            {"name": "team", "type": 3, "value": "oregon"}
        ]}]
    }))?;
    assert!(matches!(
        staff_action(&filtered),
        Some(StaffAction::Review {
            team_key: Some("oregon")
        })
    ));
    let mut invalid = filtered.clone();
    if let CommandDataOptionValue::SubCommand(ref mut options) = invalid.options[0].value {
        options.push(options[0].clone());
    }
    assert!(staff_action(&invalid).is_none());
    let mut invalid = filtered.clone();
    if let CommandDataOptionValue::SubCommand(ref mut options) = invalid.options[0].value {
        options[0].value = CommandDataOptionValue::User(UserId::new(201));
    }
    assert!(staff_action(&invalid).is_none());

    let approvals = &options[3];
    assert_eq!(approvals["name"], "approvals");
    assert_eq!(approvals["type"], 1);
    assert_eq!(approvals["options"].as_array().map(Vec::len), Some(1));
    let count = &approvals["options"][0];
    assert_eq!(count["name"], "count");
    assert_eq!(count["type"], 4);
    assert_eq!(count["required"], false);
    assert_eq!(count["min_value"], 1);
    assert_eq!(count["autocomplete"], false);
    let approvals_data = |options: serde_json::Value| -> serde_json::Result<CommandData> {
        serde_json::from_value(json!({
            "id": "1", "name": "league", "type": 1,
            "options": [{"name": "approvals", "type": 1, "options": options}]
        }))
    };
    assert!(matches!(
        staff_action(&approvals_data(json!([]))?),
        Some(StaffAction::Approvals { count: None })
    ));
    let two = json!({"name": "count", "type": 4, "value": 2});
    assert!(matches!(
        staff_action(&approvals_data(json!([two.clone()]))?),
        Some(StaffAction::Approvals { count: Some(2) })
    ));
    for invalid in [
        json!([{"name": "count", "type": 3, "value": "2"}]),
        json!([{"name": "count", "type": 10, "value": 1.5}]),
        json!([{"name": "team", "type": 4, "value": 2}]),
        json!([two.clone(), two]),
    ] {
        assert!(staff_action(&approvals_data(invalid)?).is_none());
    }

    let report = &options[4];
    assert_eq!(report["name"], "report");
    assert_eq!(report["type"], 1);
    assert!(report["options"].is_null() || report["options"].as_array().is_some_and(Vec::is_empty));
    let report_data: CommandData = serde_json::from_value(json!({
        "id": "1", "name": "league", "type": 1,
        "options": [{"name": "report", "type": 1, "options": []}]
    }))?;
    assert!(matches!(
        staff_action(&report_data),
        Some(StaffAction::Report)
    ));
    let report_with_team: CommandData = serde_json::from_value(json!({
        "id": "1", "name": "league", "type": 1,
        "options": [{"name": "report", "type": 1, "options": [
            {"name": "team", "type": 3, "value": "oregon"}
        ]}]
    }))?;
    assert!(staff_action(&report_with_team).is_none());
    Ok(())
}

#[tokio::test]
async fn report_reads_persisted_rows_only_for_league_admins_in_the_office() -> anyhow::Result<()> {
    let ids = ids();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, ids.guild_id.get())?;
    let oregon = find_team("oregon").expect("Oregon");
    league.assign(oregon, 201)?;
    league.assign(find_team("texas").expect("Texas"), 201)?;
    let oregon_assignment = league
        .current_assignment_for(oregon, 201)?
        .expect("Oregon assignment");
    let fixtures = rusqlite::Connection::open(&path)?;
    fixtures.execute(
        "INSERT INTO scheme_submissions
         (assignment_id, upload_interaction_id, submitted_at, approval_threshold,
          status, image_format, image_bytes)
         VALUES (?1, '301', unixepoch('2026-05-06T00:00:00Z'), 1, 'pending', 'png', X'01')",
        [oregon_assignment],
    )?;
    let assignments = assignment_rows(&path)?;
    let submissions = submission_rows(&path)?;
    let store = Arc::new(Mutex::new(league));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ids.office_channel_id,
    };
    let roles = [ids.admin_role_id];
    let other_roles = [RoleId::new(131)];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    let run_report = |ctx| {
        execute_staff(&ids, ctx, StaffAction::Report, &delivery, |_, _| async {
            panic!("report must not look up members")
        })
    };
    assert_eq!(
        run_report(staff).await?,
        StaffReply::Report(vec![
            "Last Submission Dates (UTC)\n\
             - Oregon — <@201> (`201`) — 2026-05-06\n\
             - Texas — <@201> (`201`) — No qualifying submission"
                .to_owned()
        ])
    );
    assert_eq!(assignment_rows(&path)?, assignments);
    assert_eq!(submission_rows(&path)?, submissions);

    fixtures.execute(
        "UPDATE team_assignments SET member_id = '0' WHERE assignment_id = ?1",
        [oregon_assignment],
    )?;
    assert!(run_report(staff).await.is_err());
    for ctx in [
        StaffContext {
            role_ids: Some(&other_roles),
            ..staff
        },
        StaffContext {
            guild_id: Some(GuildId::new(101)),
            ..staff
        },
        StaffContext {
            channel_id: ids.bot_channel_id,
            channel: Some((ids.bot_channel_id, ChannelType::Text)),
            ..staff
        },
        StaffContext {
            channel: Some((ids.office_channel_id, ChannelType::PublicThread)),
            ..staff
        },
        StaffContext {
            guild_id: None,
            ..staff
        },
        StaffContext {
            role_ids: None,
            ..staff
        },
        StaffContext {
            channel: None,
            ..staff
        },
        StaffContext {
            channel: Some((ChannelId::new(121), ChannelType::Text)),
            ..staff
        },
    ] {
        assert_eq!(run_report(ctx).await?, StaffReply::Denied);
    }
    assert_eq!(*fake.verify_calls.lock().unwrap(), 0);
    assert_eq!(*fake.creates.lock().unwrap(), 0);
    assert_eq!(*fake.edit_calls.lock().unwrap(), 0);
    assert!(fake.dms.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn report_pages_are_complete_and_fit_discord() {
    let member_ids = 10_000_000_000_000_000_000_u64..10_000_000_000_000_000_138;
    let rows = member_ids
        .clone()
        .map(|member_id| LastSubmissionDateRow {
            team_key: "middle-tennessee-state".into(),
            member_id,
            last_submission_date: None,
        })
        .collect::<Vec<_>>();
    let expected = member_ids
        .map(|id| format!("- Middle Tennessee — <@{id}> (`{id}`) — No qualifying submission"))
        .collect::<Vec<_>>();
    let pages = report_pages(&rows);
    let rendered = pages
        .iter()
        .flat_map(|page| page.lines().filter(|line| line.starts_with("- ")))
        .collect::<Vec<_>>();
    assert_eq!(report_pages(&[]), ["No Assigned Teams."]);
    assert!(pages.len() > 1);
    assert_eq!(rendered, expected);
    for (index, page) in pages.iter().enumerate() {
        assert!(page.len() <= 2_000);
        assert!(page.starts_with(&format!(
            "Last Submission Dates (UTC) ({}/{})\n",
            index + 1,
            pages.len()
        )));
    }
}

#[tokio::test]
async fn review_lists_current_pending_after_reopen_and_denies_non_staff() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut store = League::open(&path, 100)?;
    let oregon = find_team("oregon").expect("Oregon");
    let texas = find_team("texas").expect("Texas");
    let image = SubmissionImage { bytes: vec![1] };
    let settings = rusqlite::Connection::open(&path)?;
    for (team, member, uploads) in [(oregon, 201, &[301, 302][..]), (texas, 202, &[303][..])] {
        store.assign(team, member)?;
        let assignment = store
            .current_assignment_for(team, member)?
            .expect("assignment");
        for &upload in uploads {
            if upload == 302 {
                settings.execute("UPDATE league_settings SET approval_threshold = 2", [])?;
            }
            assert!(matches!(
                store.accept_submission(team, assignment, member, upload, &image)?,
                UploadOutcome::Accepted { .. }
            ));
            if upload == 302 {
                settings.execute("UPDATE league_settings SET approval_threshold = 3", [])?;
            }
        }
    }
    store.unassign(texas)?;
    drop(store);
    let before = submission_rows(&path)?;
    assert_eq!(before[0].approval_threshold, 1);
    assert_eq!(before[1].approval_threshold, 2);
    let replacement_time = before[1].submitted_at;
    settings.execute(
        "INSERT INTO submission_approvals (submission_id, admin_id) VALUES (?1, '203')",
        [before[1].id],
    )?;
    let store = Arc::new(Mutex::new(League::open(&path, 100)?));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let ids = ids();
    let roles = [ids.admin_role_id];
    let other_roles = [RoleId::new(131)];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    let no_lookup = |_: GuildId, _: UserId| -> std::future::Ready<MemberStatus> {
        panic!("review must not look up a member")
    };
    let reply = execute_staff(
        &ids,
        staff,
        StaffAction::Review { team_key: None },
        &delivery,
        no_lookup,
    )
    .await?;
    let StaffReply::Review(pages) = reply else {
        panic!("expected review pages")
    };
    assert_eq!(pages.len(), 1);
    let rows: Vec<_> = pages[0]
        .lines()
        .filter(|line| line.starts_with("- "))
        .collect();
    assert_eq!(
        rows,
        [format!(
            "- Oregon — <@201> — <t:{replacement_time}:f> — 1/2 approvals — Post needed"
        )]
    );
    for denied in [
        StaffContext {
            guild_id: None,
            ..staff
        },
        StaffContext {
            guild_id: Some(GuildId::new(101)),
            ..staff
        },
        StaffContext {
            channel_id: ids.bot_channel_id,
            ..staff
        },
        StaffContext {
            channel_id: ChannelId::new(121),
            ..staff
        },
        StaffContext {
            role_ids: None,
            ..staff
        },
        StaffContext {
            role_ids: Some(&other_roles),
            ..staff
        },
    ] {
        assert_eq!(
            execute_staff(
                &ids,
                denied,
                StaffAction::Review { team_key: None },
                &delivery,
                no_lookup
            )
            .await?,
            StaffReply::Denied
        );
        assert_eq!(
            execute_staff(
                &ids,
                denied,
                StaffAction::Review {
                    team_key: Some("oregon")
                },
                &delivery,
                no_lookup
            )
            .await?,
            StaffReply::Denied
        );
    }
    assert_eq!(*fake.creates.lock().unwrap(), 0);
    assert_eq!(*fake.edit_calls.lock().unwrap(), 0);
    assert_eq!(submission_rows(&path)?, before);
    assert_eq!(
        execute_staff(
            &ids,
            staff,
            StaffAction::Review {
                team_key: Some("unknown")
            },
            &delivery,
            no_lookup
        )
        .await?,
        StaffReply::UnknownTeam
    );
    assert_eq!(
        execute_staff(
            &ids,
            staff,
            StaffAction::Review {
                team_key: Some("texas")
            },
            &delivery,
            no_lookup
        )
        .await?,
        StaffReply::Review(vec![
            "No pending reviews or delivery problems for Texas.".into()
        ])
    );
    assert_eq!(
        execute_staff(
            &ids,
            staff,
            StaffAction::Review {
                team_key: Some("oregon")
            },
            &delivery,
            no_lookup
        )
        .await?,
        StaffReply::Review(vec![
            "Oregon: 1 review posts recovered or cleaned up; 0 still need recovery.".into()
        ])
    );
    Ok(())
}

#[test]
fn review_pages_preserve_every_row_and_fit_discord() {
    assert_eq!(
        review_pages(&[], ChannelId::new(120)),
        ["No pending Scheme Submissions or Review Post delivery problems."]
    );
    let pending: Vec<_> = (0..128)
        .map(|i| ReviewEntry {
            submission_id: i as i64,
            team_key: "oregon".into(),
            member_id: 1000 + i,
            submitted_at: 12345,
            approval_threshold: 1,
            approval_count: 0,
            status: if i % 2 == 0 {
                ReviewStatus::Pending
            } else {
                ReviewStatus::Superseded
            },
            post: Some(crate::league::review::ReviewPost {
                channel_id: 120,
                message_id: 1,
            }),
            rendered_status: Some(ReviewStatus::Pending),
            problem: None,
        })
        .collect();
    let pages = review_pages(&pending, ChannelId::new(120));
    assert!(pages.len() > 1);
    assert!(pages.iter().all(|page| page.len() <= 2_000));
    let rows: Vec<_> = pages
        .iter()
        .flat_map(|page| page.lines().filter(|line| line.starts_with("- ")))
        .collect();
    let expected: Vec<_> = (0..128)
        .map(|i| {
            if i % 2 == 0 {
                format!("- Oregon — <@{}> — <t:12345:f> — 0/1 approvals", 1000 + i)
            } else {
                format!("- Oregon — Superseded (submission #{i}) — Cleanup needed")
            }
        })
        .collect();
    assert_eq!(rows, expected);
    let unknown = ReviewEntry {
        submission_id: 1,
        team_key: "unknown".into(),
        member_id: 1,
        submitted_at: 1,
        approval_threshold: 2,
        approval_count: 0,
        status: ReviewStatus::Pending,
        post: None,
        rendered_status: None,
        problem: None,
    };
    assert!(
        review_pages(&[unknown], ChannelId::new(120))[0]
            .contains("- Unknown Team — <@1> — <t:1:f> — 0/2 approvals")
    );
}

#[tokio::test]
async fn review_sorts_pending_and_reports_invalid_member_ids() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut store = League::open(&path, 100)?;
    let image = SubmissionImage { bytes: vec![1] };
    for (key, member, upload) in [("texas", 202, 301), ("oregon", 201, 302)] {
        let team = find_team(key).expect("team");
        store.assign(team, member)?;
        let assignment = store
            .current_assignment_for(team, member)?
            .expect("assignment");
        store.accept_submission(team, assignment, member, upload, &image)?;
    }
    let rows = store.review_queue(None)?;
    assert_eq!(
        rows.iter()
            .map(|row| row.team_key.as_str())
            .collect::<Vec<_>>(),
        ["oregon", "texas"]
    );
    rusqlite::Connection::open(&path)?.execute(
        "UPDATE team_assignments SET member_id = 'invalid' WHERE team_key = 'texas'",
        [],
    )?;
    let ids = ids();
    let roles = [ids.admin_role_id];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    let no_lookup = |_: GuildId, _: UserId| -> std::future::Ready<MemberStatus> {
        panic!("review does not look up members")
    };
    let store = Arc::new(Mutex::new(store));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    assert!(
        execute_staff(
            &ids,
            staff,
            StaffAction::Review { team_key: None },
            &delivery,
            no_lookup
        )
        .await
        .is_err()
    );
    let recovery = execute_staff(
        &ids,
        staff,
        StaffAction::Review {
            team_key: Some("texas"),
        },
        &delivery,
        no_lookup,
    )
    .await?;
    assert_eq!(
        recovery.message(),
        "Couldn't complete Team recovery. Try again; some posts may still need recovery."
    );
    Ok(())
}

fn submit_data() -> CommandData {
    serde_json::from_value(json!({
        "id": "1", "name": "scheme", "type": 1,
        "options": [{"name": "submit", "type": 1, "options": [
            {"name": "team", "type": 3, "value": "oregon"},
            {"name": "screenshot", "type": 11, "value": "42"}
        ]}],
        "resolved": {"attachments": {"42": {
            "id": "42", "filename": "image.png", "size": 2,
            "url": "https://cdn.discordapp.com/a?sig=123", "proxy_url": "https://media.discordapp.net/a"
        }}}
    })).expect("command fixture")
}

fn view_data(options: serde_json::Value) -> CommandData {
    serde_json::from_value(json!({
        "id": "1", "name": "scheme", "type": 1,
        "options": [{"name": "view", "type": 1, "options": options}]
    }))
    .expect("view fixture")
}

fn view_context(ids: &DiscordIds) -> ViewContext {
    ViewContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.bot_channel_id,
        channel: Some((ids.bot_channel_id, ChannelType::Text)),
        has_member: true,
    }
}

#[test]
fn scheme_view_requires_one_team_and_preserves_submit() -> anyhow::Result<()> {
    let command = serde_json::to_value(scheme_command())?;
    let view = &command["options"][1];
    assert_eq!(view["name"], "view");
    assert_eq!(view["type"], 1);
    assert_eq!(view["options"].as_array().map(Vec::len), Some(1));
    let team = &view["options"][0];
    assert_eq!(team["name"], "team");
    assert_eq!(team["type"], 3);
    assert_eq!(team["required"], true);
    assert_eq!(team["autocomplete"], true);
    let data = view_data(json!([{"name":"team","type":3,"value":"oregon"}]));
    assert_eq!(view_team_key(&data), Some("oregon"));
    assert!(submit_action(&data).is_none());
    assert!(submit_action(&submit_data()).is_some());
    for invalid in [
        json!([]),
        json!([{"name":"team","type":4,"value":1}]),
        json!([{"name":"team","type":3,"value":"oregon"},{"name":"team","type":3,"value":"oregon"}]),
        json!([{"name":"team","type":3,"value":"oregon"},{"name":"other","type":3,"value":"x"}]),
        json!([{"name":"other","type":3,"value":"oregon"}]),
    ] {
        assert_eq!(view_team_key(&view_data(invalid)), None);
    }
    Ok(())
}

#[tokio::test]
async fn lookup_requires_the_bot_text_channel_but_not_the_admin_role() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let league = Arc::new(Mutex::new(League::open(
        &dir.path().join("league.sqlite3"),
        100,
    )?));
    let ids = ids();
    let ctx = view_context(&ids);
    let focused = view_data(json!([{"name":"team","type":3,"value":"oregon","focused":true}]));
    for denied in [
        ViewContext {
            guild_id: None,
            ..ctx
        },
        ViewContext {
            guild_id: Some(GuildId::new(101)),
            ..ctx
        },
        ViewContext {
            channel_id: ids.office_channel_id,
            channel: Some((ids.office_channel_id, ChannelType::Text)),
            ..ctx
        },
        ViewContext {
            channel: Some((ids.bot_channel_id, ChannelType::PublicThread)),
            ..ctx
        },
        ViewContext {
            channel: Some((ChannelId::new(111), ChannelType::Text)),
            ..ctx
        },
        ViewContext {
            channel: None,
            ..ctx
        },
        ViewContext {
            has_member: false,
            ..ctx
        },
    ] {
        assert!(view_choices(&ids, denied, &focused).is_empty());
        assert_eq!(
            execute_view(&ids, denied, "oregon", &league).await?,
            ViewReply::Denied
        );
    }
    assert!(
        view_choices(&ids, ctx, &focused)
            .iter()
            .any(|team| team.key == "oregon")
    );
    assert_eq!(
        view_choices(
            &ids,
            ctx,
            &view_data(json!([{"name":"team","type":3,"value":"" ,"focused":true}]))
        )
        .len(),
        25
    );
    assert!(
        view_choices(
            &ids,
            ctx,
            &view_data(json!([{"name":"team","type":3,"value":"oregon"}]))
        )
        .is_empty()
    );
    for invalid in [
        json!([]),
        json!([{"name":"team","type":4,"value":"1","focused":true}]),
        json!([{"name":"other","type":3,"value":"oregon","focused":true}]),
        json!([{"name":"team","type":3,"value":"oregon","focused":true},{"name":"extra","type":3,"value":"x"}]),
    ] {
        assert!(view_choices(&ids, ctx, &view_data(invalid)).is_empty());
    }
    assert_eq!(
        execute_view(&ids, ctx, "not-a-team", &league).await?,
        ViewReply::UnknownTeam
    );
    assert_eq!(
        execute_view(&ids, ctx, "oregon", &league).await?,
        ViewReply::Unassigned("Oregon")
    );
    {
        let mut db = league.lock().unwrap();
        let team = find_team("oregon").unwrap();
        db.assign(team, 201)?;
        let assignment = db.current_assignment_for(team, 201)?.unwrap();
        db.accept_submission(
            team,
            assignment,
            201,
            301,
            &SubmissionImage { bytes: vec![1] },
        )?;
    }
    assert_eq!(
        execute_view(&ids, ctx, "oregon", &league).await?,
        ViewReply::NoApprovedCard("Oregon")
    );
    Ok(())
}

#[tokio::test]
async fn lookup_returns_the_saved_attachment_and_distinct_empty_messages() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut db = League::open(&path, 100)?;
    let team = find_team("oregon").unwrap();
    db.assign(team, 201)?;
    let assignment = db.current_assignment_for(team, 201)?.unwrap();
    let jpeg = include_bytes!("../../tests/fixtures/static.jpg").as_slice();
    rusqlite::Connection::open(&path)?.execute(
        "INSERT INTO scheme_submissions (assignment_id, upload_interaction_id, approval_threshold, status, decision_at, image_format, image_bytes) VALUES (?1, '300', 1, 'approved', unixepoch(), 'jpeg', ?2)",
        rusqlite::params![assignment, jpeg],
    )?;
    db.accept_submission(
        team,
        assignment,
        201,
        301,
        &SubmissionImage { bytes: vec![1, 2] },
    )?;
    let league = Arc::new(Mutex::new(db));
    let ids = ids();
    let reply = execute_view(&ids, view_context(&ids), "oregon", &league).await?;
    let ViewReply::Card { team_name, image } = &reply else {
        panic!("expected active card");
    };
    assert_eq!(*team_name, "Oregon");
    assert_eq!(image.bytes.as_slice(), jpeg);
    assert_eq!(image.format, StoredImageFormat::Jpeg);
    let payload = serde_json::to_value(reply.into_edit())?;
    assert_eq!(payload["content"], "Oregon — Active Scheme Card");
    assert_eq!(payload["attachments"][0]["filename"], "scheme-card.jpg");
    assert_eq!(payload["allowed_mentions"]["parse"], json!([]));
    let png = scheme_card_attachment(StoredImage {
        format: StoredImageFormat::Png,
        bytes: vec![1, 2],
    });
    assert_eq!(
        (png.filename.as_str(), png.data.as_slice()),
        ("scheme-card.png", &[1_u8, 2][..])
    );
    for (reply, content) in [
        (ViewReply::Unassigned("Oregon"), "Oregon is unassigned."),
        (
            ViewReply::NoApprovedCard("Oregon"),
            "Oregon is assigned but has no approved Scheme Card.",
        ),
    ] {
        let payload = serde_json::to_value(reply.into_edit())?;
        assert_eq!(payload["content"], content);
        assert!(payload["attachments"].as_array().is_none_or(Vec::is_empty));
    }
    Ok(())
}

#[tokio::test]
async fn view_defers_privately_and_clears_failed_attachment_on_original_response()
-> anyhow::Result<()> {
    use serenity::all::{CommandInteraction, Message};
    use std::io::{Read, Write};
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut db = League::open(&path, 100)?;
    let team = find_team("oregon").unwrap();
    db.assign(team, 201)?;
    let assignment = db.current_assignment_for(team, 201)?.unwrap();
    let jpeg = include_bytes!("../../tests/fixtures/static.jpg").as_slice();
    rusqlite::Connection::open(&path)?.execute(
        "INSERT INTO scheme_submissions (assignment_id, upload_interaction_id, approval_threshold, status, decision_at, image_format, image_bytes) VALUES (?1, '300', 1, 'approved', unixepoch(), 'jpeg', ?2)",
        rusqlite::params![assignment, jpeg],
    )?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let server = std::thread::spawn(move || -> anyhow::Result<Vec<Vec<u8>>> {
        let mut requests = Vec::new();
        for i in 0..3 {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(connection) => break connection,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(error) => return Err(error.into()),
                }
            };
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut data = Vec::new();
            let header_end = loop {
                let mut buf = [0; 4096];
                let count = stream.read(&mut buf)?;
                anyhow::ensure!(count > 0, "request ended before headers");
                data.extend_from_slice(&buf[..count]);
                if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = std::str::from_utf8(&data[..header_end])?;
            let length: usize = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap())
                })
                .unwrap_or(0);
            while data.len() < header_end + length {
                let mut buf = [0; 4096];
                let count = stream.read(&mut buf)?;
                anyhow::ensure!(count > 0, "request ended before body");
                data.extend_from_slice(&buf[..count]);
            }
            requests.push(data);
            let (status, body) = match i {
                0 => ("204 No Content", String::new()),
                1 => (
                    "400 Bad Request",
                    r#"{"message":"failed","code":0}"#.to_owned(),
                ),
                _ => ("200 OK", serde_json::to_string(&Message::default())?),
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
        }
        listener.set_nonblocking(true)?;
        assert!(listener.accept().is_err(), "unexpected public fallback");
        Ok(requests)
    });
    let mut http = review::non_retrying_http("test-token", reqwest::Client::builder().no_proxy())?;
    http.proxy = Some(format!("http://{address}"));
    http.set_application_id(serenity::all::ApplicationId::new(401));
    let handler = Handler::new(
        ids(),
        Arc::new(Mutex::new(db)),
        review::non_retrying_http("test-token", reqwest::Client::builder().no_proxy())?,
    )?;
    let interaction: CommandInteraction = serde_json::from_value(json!({
        "id":"400", "application_id":"401", "data":view_data(json!([{"name":"team","type":3,"value":"oregon"}])),
        "guild_id":"100", "channel_id":"110", "channel":{"id":"110","type":0},
        "member":Member::default(), "token":"test", "version":1, "locale":"en-US",
        "entitlements":[], "attachment_size_limit":1024
    }))?;
    let result =
        tokio::time::timeout(Duration::from_secs(10), handler.view(&http, &interaction)).await?;
    let requests = server.join().unwrap()?;
    result?;
    let parse = |bytes: &[u8]| {
        let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        (
            String::from_utf8_lossy(&bytes[..end]).into_owned(),
            bytes[end..].to_vec(),
        )
    };
    let (first, body) = parse(&requests[0]);
    assert!(first.starts_with("POST /api/v10/interactions/400/test/callback"));
    let defer: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(defer["type"], 5);
    assert_eq!(defer["data"]["flags"], 64);
    let (attachment, body) = parse(&requests[1]);
    let (fallback, body_fallback) = parse(&requests[2]);
    assert!(attachment.starts_with("PATCH /api/v10/webhooks/401/test/messages/@original"));
    assert!(body.windows(jpeg.len()).any(|part| part == jpeg));
    assert!(fallback.starts_with("PATCH /api/v10/webhooks/401/test/messages/@original"));
    let fallback: serde_json::Value = serde_json::from_slice(&body_fallback)?;
    assert_eq!(fallback["attachments"], json!([]));
    assert_eq!(
        fallback["content"],
        "Couldn't retrieve the Scheme Card. Try again."
    );
    Ok(())
}

#[tokio::test]
async fn stalled_preview_saves_submission_preserves_pointer_and_releases_gate() -> anyhow::Result<()>
{
    use crate::league::review::{ReviewProblem, ReviewStatus};
    use std::time::Duration;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    league.assign(find_team("oregon").unwrap(), 201)?;
    let store = Arc::new(Mutex::new(league));
    let fake = review::tests::Fake::default();
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    *fake.pause_preview.lock().unwrap() = Some((entered.clone(), release));
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let ids = ids();
    let ctx = SubmitContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.bot_channel_id,
        member_id: Some(UserId::new(201)),
    };
    let data = submit_data();
    let slots = tokio::sync::Semaphore::new(2);
    let submit = execute_submit(
        &ids,
        ctx,
        submit_action(&data).unwrap(),
        301,
        &delivery,
        &slots,
        |_| async { Ok(SubmissionImage { bytes: vec![7] }) },
    );
    tokio::pin!(submit);
    tokio::select! {
        _ = &mut submit => panic!("preview did not stall"),
        _ = entered.wait() => {}
    }
    let reply = tokio::time::timeout(Duration::from_secs(7), &mut submit).await??;
    assert_eq!(reply, SubmitReply::SavedNeedsRecovery);
    let id = submission_rows(&path)?[0].id;
    let entry = store.lock().unwrap().review_entry(id)?.unwrap();
    assert_eq!(entry.status, ReviewStatus::Pending);
    assert_eq!(entry.post.unwrap().message_id, 1000);
    assert_eq!(entry.problem, Some(ReviewProblem::EditUnconfirmed));
    assert!(gate.try_lock().is_ok());
    Ok(())
}

#[tokio::test]
async fn failed_preview_edit_keeps_assignee_receipt_honest() -> anyhow::Result<()> {
    use crate::league::review::{ReviewProblem, ReviewStatus};
    for create_fails in [true, false] {
        let (dir, store, _id) = review::tests::fixture()?;
        let fake = review::tests::Fake::default();
        *fake.create_fails.lock().unwrap() = create_fails;
        if !create_fails {
            *fake.edit_failure.lock().unwrap() = Some(review::EditFailure::Unavailable);
        }
        let gate = tokio::sync::Mutex::new(());
        let delivery = review::ReviewDelivery {
            league: &store,
            gate: &gate,
            transport: &fake,
            office_id: ChannelId::new(120),
        };
        let ids = ids();
        let ctx = SubmitContext {
            guild_id: Some(ids.guild_id),
            channel_id: ids.bot_channel_id,
            member_id: Some(UserId::new(201)),
        };
        let data = submit_data();
        let reply = execute_submit(
            &ids,
            ctx,
            submit_action(&data).unwrap(),
            302,
            &delivery,
            &tokio::sync::Semaphore::new(2),
            |_| async { Ok(SubmissionImage { bytes: vec![7] }) },
        )
        .await?;
        assert_eq!(reply, SubmitReply::SavedNeedsRecovery);
        assert_eq!(
            reply.message(),
            "Scheme Card saved, but its Review Post needs staff recovery."
        );
        let id = submission_rows(&dir.path().join("league.sqlite3"))?[1].id;
        let entry = store.lock().unwrap().review_entry(id)?.unwrap();
        assert_eq!(entry.status, ReviewStatus::Pending);
        assert_eq!(
            entry.problem,
            Some(if create_fails {
                ReviewProblem::CreateFailed
            } else {
                ReviewProblem::EditFailed
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn replacement_and_handoff_project_the_committed_outcome() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    league.assign(find_team("oregon").unwrap(), 201)?;
    let store = Arc::new(Mutex::new(league));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let ids = ids();
    let ctx = SubmitContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.bot_channel_id,
        member_id: Some(UserId::new(201)),
    };
    let data = submit_data();
    let action = submit_action(&data).unwrap();
    let slots = tokio::sync::Semaphore::new(2);
    for upload in [301, 302] {
        assert_eq!(
            execute_submit(&ids, ctx, action, upload, &delivery, &slots, |_| async {
                Ok(SubmissionImage {
                    bytes: vec![upload as u8],
                })
            })
            .await?,
            SubmitReply::Accepted
        );
    }
    {
        let posts = fake.posts.lock().unwrap();
        assert_eq!(posts[&1000].content, "Oregon — Superseded");
        assert!(posts[&1000].image.is_none());
        assert!(posts[&1001].image.is_some());
    }
    assert!(fake.dms.lock().unwrap().is_empty());
    let roles = [ids.admin_role_id];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    assert!(matches!(
        execute_staff(
            &ids,
            staff,
            StaffAction::Unassign { team_key: "oregon" },
            &delivery,
            |_, _| async { panic!("unassign must not look up members") }
        )
        .await?,
        StaffReply::Unassign(UnassignOutcome::Unassigned {
            closed_submission_id: Some(_)
        })
    ));
    let posts = fake.posts.lock().unwrap();
    assert_eq!(posts[&1001].content, "Oregon — Assignment ended");
    assert!(posts[&1001].image.is_none());
    assert_eq!(*fake.creates.lock().unwrap(), 2);
    assert!(fake.dms.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn failed_cleanup_does_not_prevent_replacement_or_repeat_unassign() -> anyhow::Result<()> {
    use crate::league::review::ReviewProblem;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    league.assign(find_team("oregon").unwrap(), 201)?;
    let store = Arc::new(Mutex::new(league));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let ids = ids();
    let ctx = SubmitContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.bot_channel_id,
        member_id: Some(UserId::new(201)),
    };
    let data = submit_data();
    let action = submit_action(&data).unwrap();
    let slots = tokio::sync::Semaphore::new(2);
    let load = |_| async { Ok(SubmissionImage { bytes: vec![7] }) };
    assert_eq!(
        execute_submit(&ids, ctx, action, 301, &delivery, &slots, load).await?,
        SubmitReply::Accepted
    );
    *fake.edit_failure.lock().unwrap() = Some(review::EditFailure::Unavailable);
    assert_eq!(
        execute_submit(&ids, ctx, action, 302, &delivery, &slots, load).await?,
        SubmitReply::Accepted
    );
    let rows = submission_rows(&path)?;
    assert_eq!(
        store
            .lock()
            .unwrap()
            .review_entry(rows[0].id)?
            .unwrap()
            .problem,
        Some(ReviewProblem::EditFailed)
    );
    assert!(fake.posts.lock().unwrap()[&1001].image.is_some());
    let roles = [ids.admin_role_id];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
        channel: Some((ids.office_channel_id, ChannelType::Text)),
        role_ids: Some(&roles),
    };
    let no_lookup = |_, _| async { panic!("unassign must not look up members") };
    *fake.edit_failure.lock().unwrap() = Some(review::EditFailure::Unavailable);
    let reply = execute_staff(
        &ids,
        staff,
        StaffAction::Unassign { team_key: "oregon" },
        &delivery,
        no_lookup,
    )
    .await?;
    assert_eq!(reply, StaffReply::UnassignedNeedsCleanup);
    assert_eq!(
        reply.message(),
        "Team unassigned, but a Review Post still needs cleanup."
    );
    assert_eq!(
        store
            .lock()
            .unwrap()
            .review_entry(rows[1].id)?
            .unwrap()
            .problem,
        Some(ReviewProblem::EditFailed)
    );
    assert_eq!(
        execute_staff(
            &ids,
            staff,
            StaffAction::Unassign { team_key: "oregon" },
            &delivery,
            no_lookup
        )
        .await?,
        StaffReply::Unassign(UnassignOutcome::AlreadyUnassigned)
    );
    assert_eq!(*fake.creates.lock().unwrap(), 2);
    Ok(())
}

#[tokio::test]
async fn rejected_replayed_and_failed_uploads_do_not_project() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    league.assign(find_team("oregon").unwrap(), 201)?;
    let store = Arc::new(Mutex::new(league));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let ids = ids();
    let ctx = SubmitContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.bot_channel_id,
        member_id: Some(UserId::new(201)),
    };
    let data = submit_data();
    let action = submit_action(&data).unwrap();
    let slots = tokio::sync::Semaphore::new(2);
    let load = |_| async { Ok(SubmissionImage { bytes: vec![7] }) };
    assert_eq!(
        execute_submit(&ids, ctx, action, 301, &delivery, &slots, load).await?,
        SubmitReply::Accepted
    );
    let calls = (
        *fake.creates.lock().unwrap(),
        *fake.verify_calls.lock().unwrap(),
        *fake.edit_calls.lock().unwrap(),
    );
    assert_eq!(
        execute_submit(&ids, ctx, action, 301, &delivery, &slots, load).await?,
        SubmitReply::Replay
    );
    assert_eq!(
        execute_submit(
            &ids,
            SubmitContext {
                channel_id: ids.office_channel_id,
                ..ctx
            },
            action,
            302,
            &delivery,
            &slots,
            load
        )
        .await?,
        SubmitReply::Denied
    );
    rusqlite::Connection::open(&path)?.execute_batch("CREATE TRIGGER reject_submission BEFORE INSERT ON scheme_submissions BEGIN SELECT RAISE(ABORT, 'failed'); END;")?;
    assert!(
        execute_submit(&ids, ctx, action, 302, &delivery, &slots, load)
            .await
            .is_err()
    );
    assert_eq!(
        (
            *fake.creates.lock().unwrap(),
            *fake.verify_calls.lock().unwrap(),
            *fake.edit_calls.lock().unwrap()
        ),
        calls
    );
    assert_eq!(submission_rows(&path)?.len(), 1);
    Ok(())
}

#[test]
fn scheme_submit_requires_a_team_and_one_resolved_attachment() -> anyhow::Result<()> {
    let command = serde_json::to_value(scheme_command())?;
    assert_eq!(command["name"], "scheme");
    assert_eq!(command["options"][0]["name"], "submit");
    let team = &command["options"][0]["options"][0];
    assert_eq!(team["name"], "team");
    assert_eq!(team["type"], 3);
    assert_eq!(team["required"], true);
    assert_eq!(team["autocomplete"], true);
    let image = &command["options"][0]["options"][1];
    assert_eq!(image["name"], "screenshot");
    assert_eq!(image["type"], 11);
    assert_eq!(image["required"], true);
    let data = submit_data();
    assert!(submit_action(&data).is_some());
    let mut bad = data.clone();
    bad.resolved.attachments.clear();
    assert!(submit_action(&bad).is_none());
    let mut bad = data.clone();
    let mut extra = bad
        .resolved
        .attachments
        .values()
        .next()
        .expect("attachment")
        .clone();
    extra.id = serenity::all::AttachmentId::new(43);
    bad.resolved.attachments.insert(extra.id, extra);
    assert!(submit_action(&bad).is_none());
    let mut bad = data.clone();
    if let CommandDataOptionValue::SubCommand(ref mut options) = bad.options[0].value {
        options.pop();
    }
    assert!(submit_action(&bad).is_none());
    let mut bad = data.clone();
    if let CommandDataOptionValue::SubCommand(ref mut options) = bad.options[0].value {
        options.push(options[0].clone());
    }
    assert!(submit_action(&bad).is_none());
    let mut bad = data;
    if let CommandDataOptionValue::SubCommand(ref mut options) = bad.options[0].value {
        options[1].value = CommandDataOptionValue::String("https://example.com".into());
    }
    assert!(submit_action(&bad).is_none());
    Ok(())
}

#[tokio::test]
async fn submit_preflight_rejects_invalid_context_team_or_assignee_before_loading()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut league = League::open(&path, 100)?;
    league.assign(find_team("oregon").expect("Oregon"), 201)?;
    let league = Arc::new(Mutex::new(league));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &league,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let ids = ids();
    let ctx = SubmitContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.bot_channel_id,
        member_id: Some(UserId::new(201)),
    };
    let data = submit_data();
    let action = submit_action(&data).expect("valid action");
    let slots = tokio::sync::Semaphore::new(2);
    let no_load = |_| async { panic!("must not load") };
    for denied in [
        SubmitContext {
            guild_id: None,
            ..ctx
        },
        SubmitContext {
            guild_id: Some(GuildId::new(101)),
            ..ctx
        },
        SubmitContext {
            channel_id: ids.office_channel_id,
            ..ctx
        },
        SubmitContext {
            channel_id: ChannelId::new(111),
            ..ctx
        },
        SubmitContext {
            member_id: None,
            ..ctx
        },
    ] {
        assert_eq!(
            execute_submit(&ids, denied, action, 301, &delivery, &slots, no_load).await?,
            SubmitReply::Denied
        );
        assert!(submit_choices(&ids, denied, "oregon").is_empty());
    }
    assert_eq!(submit_choices(&ids, ctx, "").len(), 25);
    let mut bad_data = submit_data();
    bad_data
        .resolved
        .attachments
        .values_mut()
        .next()
        .expect("attachment")
        .size = 0;
    assert_eq!(
        execute_submit(
            &ids,
            ctx,
            submit_action(&bad_data).expect("action"),
            301,
            &delivery,
            &slots,
            no_load
        )
        .await?,
        SubmitReply::InvalidAttachment
    );
    assert_eq!(
        execute_submit(
            &ids,
            SubmitContext {
                member_id: Some(UserId::new(202)),
                ..ctx
            },
            action,
            301,
            &delivery,
            &slots,
            no_load
        )
        .await?,
        SubmitReply::NotAssignee
    );
    assert_eq!(
        execute_submit(
            &ids,
            ctx,
            SubmitAction {
                team_key: "not-a-team",
                ..action
            },
            301,
            &delivery,
            &slots,
            no_load
        )
        .await?,
        SubmitReply::UnknownTeam
    );
    let _held = slots.acquire_many(2).await?;
    assert_eq!(
        execute_submit(&ids, ctx, action, 301, &delivery, &slots, no_load).await?,
        SubmitReply::Busy
    );
    assert!(crate::league::test_support::submission_rows(&path)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn submit_commits_only_after_media_and_assignment_checks() -> anyhow::Result<()> {
    use super::attachment::{MediaError, normalize_image};
    use crate::league::test_support::submission_rows;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let mut store = League::open(&path, 100)?;
    store.assign(find_team("oregon").expect("Oregon"), 201)?;
    let store = Arc::new(Mutex::new(store));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let ids = ids();
    let ctx = SubmitContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.bot_channel_id,
        member_id: Some(UserId::new(201)),
    };
    let data = submit_data();
    let action = submit_action(&data).expect("valid action");
    let slots = tokio::sync::Semaphore::new(2);
    let bmp_pixels = RgbaImage::from_fn(2, 2, |x, y| Rgba([32 * x as u8, 70 * y as u8, 4, 255]));
    let mut bmp = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(bmp_pixels.clone()).write_to(&mut bmp, ImageFormat::Bmp)?;
    let bmp = bmp.into_inner();
    assert_eq!(
        execute_submit(&ids, ctx, action, 301, &delivery, &slots, |_| async {
            normalize_image(&bmp, None)
        })
        .await?,
        SubmitReply::Accepted
    );
    drop(store);
    let store = Arc::new(Mutex::new(League::open(&path, 100)?));
    let fake = review::tests::Fake::default();
    let gate = tokio::sync::Mutex::new(());
    let delivery = ReviewDelivery {
        league: &store,
        gate: &gate,
        transport: &fake,
        office_id: ChannelId::new(120),
    };
    let before = submission_rows(&path)?;
    assert_eq!(before.len(), 1);
    let pending = &before[0];
    assert_eq!(pending.status, "pending");
    assert_eq!(pending.image_format.as_deref(), Some("png"));
    let stored_bytes = pending.image_bytes.as_deref().expect("stored image");
    assert_eq!(image::guess_format(stored_bytes)?, ImageFormat::Png);
    assert_eq!(
        image::load_from_memory(stored_bytes)?.into_rgba8(),
        bmp_pixels
    );
    for (upload_id, error, expected) in [
        (302, MediaError::Invalid, SubmitReply::InvalidAttachment),
        (303, MediaError::Unavailable, SubmitReply::DownloadFailed),
        (304, MediaError::OutputTooLarge, SubmitReply::OutputTooLarge),
        (
            305,
            MediaError::ProcessingFailed,
            SubmitReply::ProcessingFailed,
        ),
    ] {
        assert_eq!(
            execute_submit(&ids, ctx, action, upload_id, &delivery, &slots, |_| async {
                Err(error)
            })
            .await?,
            expected
        );
        assert!(!store.lock().expect("lock").has_upload(upload_id)?);
        assert_eq!(submission_rows(&path)?, before);
    }
    assert_eq!(
        execute_submit(&ids, ctx, action, 301, &delivery, &slots, |_| async {
            panic!("replay loads")
        })
        .await?,
        SubmitReply::Replay
    );
    let mut other = League::open(&path, 100)?;
    assert_eq!(
        execute_submit(&ids, ctx, action, 306, &delivery, &slots, |_| async {
            let team = find_team("oregon").expect("Oregon");
            other.unassign(team).expect("unassign");
            other.assign(team, 201).expect("reassign");
            normalize_image(&bmp, None)
        })
        .await?,
        SubmitReply::AssignmentChanged
    );
    assert!(!store.lock().expect("lock").has_upload(306)?);
    Ok(())
}
