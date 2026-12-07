use super::*;
use crate::league::test_support::assignment_rows;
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
    let mut no_staff_commands = office.clone();
    no_staff_commands.permission_overwrites[1].deny = Permissions::USE_APPLICATION_COMMANDS;
    assert!(check_setup(&ids, &guild, &bot, &chat, &no_staff_commands).is_err());

    guild.roles.remove(&ids.admin_role_id);
    assert!(check_setup(&ids, &guild, &bot, &chat, &office).is_err());
    Ok(())
}

#[tokio::test]
async fn office_commands_write_only_when_authorized_and_valid() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("league.sqlite3");
    let store = Arc::new(Mutex::new(League::open(&path, 100)?));
    let ids = ids();
    let roles = [ids.admin_role_id];
    let administrator_only = [RoleId::new(131)];
    let staff = StaffContext {
        guild_id: Some(ids.guild_id),
        channel_id: ids.office_channel_id,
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
            execute_staff(&ids, denied, assign, Arc::clone(&store), no_lookup).await?,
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
            Arc::clone(&store),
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
        let reply = execute_staff(&ids, staff, assign, Arc::clone(&store), |guild, user| {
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
        execute_staff(&ids, staff, assign, Arc::clone(&store), human).await?,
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
        execute_staff(&ids, removed, unassign, Arc::clone(&store), no_lookup).await?,
        StaffReply::Denied
    );
    assert_eq!(assignment_rows(&path)?, assigned_rows);
    drop(store);

    let store = Arc::new(Mutex::new(League::open(&path, 100)?));
    let moved = DiscordIds {
        office_channel_id: ChannelId::new(122),
        ..ids
    };
    let new_office = StaffContext {
        channel_id: moved.office_channel_id,
        ..staff
    };
    assert_eq!(
        execute_staff(&moved, staff, unassign, Arc::clone(&store), no_lookup).await?,
        StaffReply::Denied
    );
    let challenger = StaffAction::Assign {
        team_key: "oregon",
        member_id: UserId::new(202),
    };
    assert_eq!(
        execute_staff(&moved, new_office, challenger, Arc::clone(&store), human).await?,
        StaffReply::Assign(AssignOutcome::Occupied)
    );
    assert_eq!(assignment_rows(&path)?, assigned_rows);
    assert_eq!(
        execute_staff(&moved, new_office, unassign, store, no_lookup).await?,
        StaffReply::Unassign(UnassignOutcome::Unassigned)
    );
    assert!(assignment_rows(&path)?[0].ended_at.is_some());
    Ok(())
}

#[test]
fn guild_command_exposes_only_assignment_operations() -> anyhow::Result<()> {
    let command = serde_json::to_value(league_command())?;
    assert_eq!(command["name"], "league");
    let options = command["options"]
        .as_array()
        .expect("league has subcommands");
    assert_eq!(options.len(), 2);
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
    Ok(())
}
