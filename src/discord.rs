mod attachment;
mod lookup;
mod review;
mod submission;
#[cfg(test)]
mod tests;

use std::{
    future::Future,
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, anyhow, ensure};
use serenity::all::{
    ChannelId, ChannelType, CommandData, CommandDataOption, CommandDataOptionValue,
    CommandInteraction, CommandOptionType, Context, CreateAllowedMentions,
    CreateAutocompleteResponse, CreateCommand, CreateCommandOption, CreateInteractionResponse,
    CreateInteractionResponseFollowup, CreateInteractionResponseMessage, EditInteractionResponse,
    EventHandler, GuildChannel, GuildId, Http, HttpError, Interaction, Member, PartialGuild,
    PermissionOverwriteType, Permissions, RoleId, UserId,
};
use serenity::async_trait;

use crate::{
    catalog::{Team, autocomplete, find_team},
    league::{
        AssignOutcome, LastSubmissionDateRow, League, UnassignOutcome,
        review::{ReviewEntry, ReviewProblem, ReviewStatus},
    },
};
use lookup::{ViewContext, view_choices};
pub(crate) use review::non_retrying_http;
use review::{DeliveryOutcome, DiscordReviewTransport, ReviewDelivery, ReviewTransport};
pub(crate) use submission::scheme_command;
use submission::{
    SubmitContext, execute_submit, permits_submit, scheme_options, submit_action, submit_choices,
    submit_options,
};

#[derive(Clone, Copy)]
pub(crate) struct DiscordIds {
    pub guild_id: GuildId,
    pub bot_channel_id: ChannelId,
    pub office_channel_id: ChannelId,
    pub admin_role_id: RoleId,
}

pub(crate) async fn validate_startup(http: &Http, ids: &DiscordIds) -> anyhow::Result<()> {
    let guild = ids
        .guild_id
        .to_partial_guild(http)
        .await
        .map_err(|_| anyhow!("cannot load the configured Discord server"))?;
    let bot = http
        .get_current_user()
        .await
        .map_err(|_| anyhow!("cannot authenticate the Discord bot"))?;
    let bot_member = http
        .get_member(ids.guild_id, bot.id)
        .await
        .map_err(|_| anyhow!("cannot find the bot in the configured Discord server"))?;
    ensure!(
        bot_member.user.id == bot.id && bot_member.user.bot,
        "unexpected Discord bot identity"
    );
    let bot_channel = ids
        .bot_channel_id
        .to_channel(http)
        .await
        .ok()
        .and_then(|c| c.guild())
        .context("cannot load the configured bot channel")?;
    let office = ids
        .office_channel_id
        .to_channel(http)
        .await
        .ok()
        .and_then(|c| c.guild())
        .context("cannot load the configured League Office")?;
    check_setup(ids, &guild, &bot_member, &bot_channel, &office)
}

fn check_setup(
    ids: &DiscordIds,
    guild: &PartialGuild,
    bot: &Member,
    bot_channel: &GuildChannel,
    office: &GuildChannel,
) -> anyhow::Result<()> {
    ensure!(
        guild.id == ids.guild_id && bot.guild_id == ids.guild_id,
        "Discord server or bot membership does not match the configuration"
    );
    ensure!(
        ids.bot_channel_id != ids.office_channel_id,
        "the bot channel and League Office must differ"
    );
    ensure!(
        bot_channel.id == ids.bot_channel_id
            && bot_channel.guild_id == ids.guild_id
            && bot_channel.kind == ChannelType::Text,
        "bot channel must be the configured text channel in the configured Discord server"
    );
    ensure!(
        guild
            .user_permissions_in(bot_channel, bot)
            .contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
        "bot needs View Channel and Send Messages in the bot channel"
    );
    check_office(ids, guild, bot, office)
}

fn check_office(
    ids: &DiscordIds,
    guild: &PartialGuild,
    bot: &Member,
    office: &GuildChannel,
) -> anyhow::Result<()> {
    ensure!(
        guild.id == ids.guild_id
            && bot.guild_id == ids.guild_id
            && bot.user.bot
            && office.id == ids.office_channel_id
            && office.guild_id == ids.guild_id
            && office.kind == ChannelType::Text
            && ids.bot_channel_id != ids.office_channel_id,
        "invalid League Office or bot identity"
    );
    ensure!(
        guild.user_permissions_in(office, bot).contains(
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES | Permissions::ATTACH_FILES
        ),
        "bot needs View Channel, Send Messages and Attach Files in the League Office"
    );
    let everyone_id = RoleId::new(ids.guild_id.get());
    ensure!(
        ids.admin_role_id != everyone_id,
        "the League Admin role cannot be @everyone"
    );
    let everyone = guild
        .roles
        .get(&everyone_id)
        .context("Discord server is missing @everyone")?;
    let admin = guild
        .roles
        .get(&ids.admin_role_id)
        .context("the League Admin role is missing")?;
    ensure!(
        admin.tags.bot_id.is_none(),
        "the League Admin role cannot be a Discord-managed bot role"
    );
    let everyone_overwrite = office
        .permission_overwrites
        .iter()
        .find(|entry| entry.kind == PermissionOverwriteType::Role(everyone_id))
        .context("the League Office must deny View Channel to @everyone")?;
    ensure!(
        everyone_overwrite.deny.contains(Permissions::VIEW_CHANNEL),
        "the League Office must deny View Channel to @everyone"
    );
    let staff_overwrite = office
        .permission_overwrites
        .iter()
        .find(|entry| entry.kind == PermissionOverwriteType::Role(ids.admin_role_id))
        .context("the League Office must allow View Channel for the League Admin role")?;
    ensure!(
        staff_overwrite.allow.contains(Permissions::VIEW_CHANNEL),
        "the League Office must allow View Channel for the League Admin role"
    );

    for entry in office
        .permission_overwrites
        .iter()
        .filter(|entry| entry.allow.contains(Permissions::VIEW_CHANNEL))
    {
        let approved = match entry.kind {
            PermissionOverwriteType::Member(user_id) => user_id == bot.user.id,
            PermissionOverwriteType::Role(role_id) => {
                role_id == ids.admin_role_id
                    || guild
                        .roles
                        .get(&role_id)
                        .is_some_and(|role| role.managed && role.tags.bot_id == Some(bot.user.id))
            }
            _ => false,
        };
        ensure!(
            approved,
            "the League Office grants View Channel to a role or member outside the League Admin role and bot"
        );
    }

    let base = everyone.permissions | admin.permissions;
    if !base.contains(Permissions::ADMINISTRATOR) {
        let permissions = (base - everyone_overwrite.deny) | everyone_overwrite.allow;
        let permissions = (permissions - staff_overwrite.deny) | staff_overwrite.allow;
        ensure!(
            permissions.contains(Permissions::USE_APPLICATION_COMMANDS),
            "League Admins need Use Application Commands in the League Office"
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct StaffContext<'a> {
    guild_id: Option<GuildId>,
    channel_id: ChannelId,
    channel: Option<(ChannelId, ChannelType)>,
    role_ids: Option<&'a [RoleId]>,
}

#[derive(Clone, Copy)]
enum StaffAction<'a> {
    Approvals {
        count: Option<i64>,
    },
    Review {
        team_key: Option<&'a str>,
    },
    Report,
    Assign {
        team_key: &'a str,
        member_id: UserId,
    },
    Unassign {
        team_key: &'a str,
    },
}

enum MemberStatus {
    Human,
    NotCurrentHuman,
    Unavailable,
}

#[derive(Debug, PartialEq, Eq)]
enum StaffReply {
    ApprovalThreshold(i64),
    InvalidApprovalThreshold,
    Review(Vec<String>),
    Report(Vec<String>),
    Denied,
    UnknownTeam,
    NotCurrentHuman,
    MemberLookupUnavailable,
    RecoveryUnavailable,
    Assign(AssignOutcome),
    Unassign(UnassignOutcome),
    UnassignedNeedsCleanup,
}

fn permits_staff(ids: &DiscordIds, ctx: StaffContext<'_>) -> bool {
    ctx.guild_id == Some(ids.guild_id)
        && ctx.channel_id == ids.office_channel_id
        && ctx.channel == Some((ids.office_channel_id, ChannelType::Text))
        && ctx
            .role_ids
            .is_some_and(|roles| roles.contains(&ids.admin_role_id))
}

fn private_message(content: impl Into<String>) -> CreateInteractionResponse {
    CreateInteractionResponse::Message(
        CreateInteractionResponseMessage::new()
            .content(content)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
}

async fn league_db<R: Send + 'static>(
    league: &Arc<Mutex<League>>,
    work: impl FnOnce(&mut League) -> rusqlite::Result<R> + Send + 'static,
) -> anyhow::Result<R> {
    let league = Arc::clone(league);
    tokio::task::spawn_blocking(move || {
        let mut league = league
            .lock()
            .map_err(|_| anyhow!("League database lock poisoned"))?;
        Ok(work(&mut league)?)
    })
    .await?
}

fn staff_choices(ids: &DiscordIds, ctx: StaffContext<'_>, query: &str) -> Vec<&'static Team> {
    if permits_staff(ids, ctx) {
        autocomplete(query)
    } else {
        Vec::new()
    }
}

async fn execute_staff<F, Fut>(
    ids: &DiscordIds,
    ctx: StaffContext<'_>,
    action: StaffAction<'_>,
    reviews: &ReviewDelivery<'_, impl ReviewTransport>,
    lookup: F,
) -> anyhow::Result<StaffReply>
where
    F: FnOnce(GuildId, UserId) -> Fut + Send,
    Fut: Future<Output = MemberStatus> + Send,
{
    if !permits_staff(ids, ctx) {
        return Ok(StaffReply::Denied);
    }
    if let StaffAction::Report = action {
        let rows = reviews.db(|league| league.last_submission_dates()).await?;
        return Ok(StaffReply::Report(report_pages(&rows)));
    }
    if let StaffAction::Approvals { count } = action {
        let count = match count {
            None => reviews.db(|league| league.approval_threshold()).await?,
            Some(count) if count <= 0 => return Ok(StaffReply::InvalidApprovalThreshold),
            Some(count) => {
                reviews
                    .db(move |league| league.set_approval_threshold(count))
                    .await?;
                count
            }
        };
        return Ok(StaffReply::ApprovalThreshold(count));
    }
    if let StaffAction::Review { team_key } = action {
        if let Some(key) = team_key {
            let Some(team) = find_team(key) else {
                return Ok(StaffReply::UnknownTeam);
            };
            let summary = match reviews.recover_team(team).await {
                Ok(summary) => summary,
                Err(_) => {
                    tracing::error!("Team recovery database operation failed");
                    return Ok(StaffReply::RecoveryUnavailable);
                }
            };
            let message = if summary.completed + summary.failed + summary.deferred == 0 {
                format!("No pending reviews or delivery problems for {}.", team.name)
            } else {
                let mut message = format!(
                    "{}: {} review posts recovered or cleaned up; {} still need recovery.",
                    team.name, summary.completed, summary.failed
                );
                if summary.deferred > 0 {
                    message.push_str(&format!(" {} deferred.", summary.deferred));
                }
                message
            };
            return Ok(StaffReply::Review(vec![message]));
        }
        return Ok(StaffReply::Review(review_pages(
            &reviews.db(|league| league.review_queue(None)).await?,
            ids.office_channel_id,
        )));
    }
    let team_key = match action {
        StaffAction::Assign { team_key, .. } | StaffAction::Unassign { team_key } => team_key,
        StaffAction::Approvals { .. } | StaffAction::Review { .. } | StaffAction::Report => {
            unreachable!("non-assignment command returned above")
        }
    };
    let Some(team) = find_team(team_key) else {
        return Ok(StaffReply::UnknownTeam);
    };
    let member = if let StaffAction::Assign { member_id, .. } = action {
        match lookup(ids.guild_id, member_id).await {
            MemberStatus::Human => Some(member_id.get()),
            MemberStatus::NotCurrentHuman => return Ok(StaffReply::NotCurrentHuman),
            MemberStatus::Unavailable => return Ok(StaffReply::MemberLookupUnavailable),
        }
    } else {
        None
    };
    if let Some(member_id) = member {
        return Ok(StaffReply::Assign(
            reviews
                .db(move |league| league.assign(team, member_id))
                .await?,
        ));
    }
    let guard = reviews.gate.lock().await;
    let outcome = reviews.db(move |league| league.unassign(team)).await?;
    if let UnassignOutcome::Unassigned {
        closed_submission_id: Some(id),
    } = outcome
        && reviews.project_locked(id, &guard).await == DeliveryOutcome::NeedsRecovery
    {
        return Ok(StaffReply::UnassignedNeedsCleanup);
    }
    Ok(StaffReply::Unassign(outcome))
}

pub(crate) fn league_command() -> CreateCommand {
    let team = || {
        CreateCommandOption::new(CommandOptionType::String, "team", "Dynasty Team")
            .required(true)
            .set_autocomplete(true)
    };
    CreateCommand::new("league")
        .description("Manage the League in the League Office")
        .add_option(
            CreateCommandOption::new(CommandOptionType::SubCommand, "assign", "Assign a Team")
                .add_sub_option(team())
                .add_sub_option(
                    CreateCommandOption::new(
                        CommandOptionType::User,
                        "member",
                        "Current server member",
                    )
                    .required(true),
                ),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "unassign",
                "End a Team Assignment",
            )
            .add_sub_option(team()),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "review",
                "List pending Scheme Submissions",
            )
            .add_sub_option(team().required(false)),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "approvals",
                "Show or change the Approval Threshold for future uploads",
            )
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::Integer,
                    "count",
                    "Number of approvals required",
                )
                .required(false)
                .min_int_value(1),
            ),
        )
        .add_option(CreateCommandOption::new(
            CommandOptionType::SubCommand,
            "report",
            "Show Last Submission Dates for Assigned Teams",
        ))
}

fn league_options(data: &CommandData) -> Option<(&str, &[CommandDataOption])> {
    let [subcommand] = data.options.as_slice() else {
        return None;
    };
    match (&*subcommand.name, &subcommand.value) {
        (
            name @ ("assign" | "unassign" | "review" | "approvals" | "report"),
            CommandDataOptionValue::SubCommand(options),
        ) => Some((name, options)),
        _ => None,
    }
}

fn staff_action(data: &CommandData) -> Option<StaffAction<'_>> {
    let (subcommand, options) = league_options(data)?;
    if subcommand == "report" {
        return options.is_empty().then_some(StaffAction::Report);
    }
    if subcommand == "approvals" {
        return match options {
            [] => Some(StaffAction::Approvals { count: None }),
            [
                CommandDataOption {
                    name,
                    value: CommandDataOptionValue::Integer(count),
                    ..
                },
            ] if name == "count" => Some(StaffAction::Approvals {
                count: Some(*count),
            }),
            _ => None,
        };
    }
    if subcommand == "review" {
        return match options {
            [] => Some(StaffAction::Review { team_key: None }),
            [
                CommandDataOption {
                    name,
                    value: CommandDataOptionValue::String(team_key),
                    ..
                },
            ] if name == "team" => Some(StaffAction::Review {
                team_key: Some(team_key),
            }),
            _ => None,
        };
    }
    let team = options.iter().find(|option| option.name == "team")?;
    let CommandDataOptionValue::String(team_key) = &team.value else {
        return None;
    };
    match subcommand {
        "assign" if options.len() == 2 => {
            let member = options.iter().find(|option| option.name == "member")?;
            let CommandDataOptionValue::User(member_id) = member.value else {
                return None;
            };
            Some(StaffAction::Assign {
                team_key,
                member_id,
            })
        }
        "unassign" if options.len() == 1 => Some(StaffAction::Unassign { team_key }),
        _ => None,
    }
}

fn paginate_staff_rows(heading: &str, rows: impl ExactSizeIterator<Item = String>) -> Vec<String> {
    // Reserve enough space for the largest possible page number and total.
    let row_count = rows.len();
    let heading_limit = format!("{heading} ({row_count}/{row_count})\n").len();
    let mut pages = Vec::new();
    let mut body = String::new();
    for row in rows {
        if !body.is_empty() && heading_limit + body.len() + 1 + row.len() > 2_000 {
            pages.push(std::mem::take(&mut body));
        }
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&row);
    }
    pages.push(body);
    let count = pages.len();
    pages
        .into_iter()
        .enumerate()
        .map(|(index, body)| {
            if count == 1 {
                format!("{heading}\n{body}")
            } else {
                format!("{heading} ({}/{count})\n{body}", index + 1)
            }
        })
        .collect()
}

const REPORT_HEADING: &str = "Last Submission Dates (UTC)";

fn report_pages(rows: &[LastSubmissionDateRow]) -> Vec<String> {
    if rows.is_empty() {
        return vec!["No Assigned Teams.".into()];
    }
    paginate_staff_rows(
        REPORT_HEADING,
        rows.iter().map(|row| {
            let team = find_team(&row.team_key).map_or("Unknown Team", |team| team.name);
            let member = row.member_id;
            let date = row
                .last_submission_date
                .as_deref()
                .unwrap_or("No qualifying submission");
            format!("- {team} — <@{member}> (`{member}`) — {date}")
        }),
    )
}

fn review_pages(pending: &[ReviewEntry], office_id: ChannelId) -> Vec<String> {
    if pending.is_empty() {
        return vec!["No pending Scheme Submissions or Review Post delivery problems.".into()];
    }
    paginate_staff_rows(
        "Pending Scheme Submissions",
        pending.iter().map(|submission| {
            let team = find_team(&submission.team_key).map_or("Unknown Team", |team| team.name);
            let mut row = match submission.status {
                ReviewStatus::Pending => format!(
                    "- {} — <@{}> — <t:{}:f> — {}/{} approvals",
                    team,
                    submission.member_id,
                    submission.submitted_at,
                    submission.approval_count,
                    submission.approval_threshold
                ),
                status => {
                    let outcome = match status {
                        ReviewStatus::Approved => "Approved",
                        ReviewStatus::Rejected => "Rejected",
                        ReviewStatus::Superseded => "Superseded",
                        ReviewStatus::AssignmentEnded => "Assignment ended",
                        ReviewStatus::Pending => unreachable!(),
                    };
                    format!(
                        "- {team} — {outcome} (submission #{})",
                        submission.submission_id
                    )
                }
            };
            let label = match submission.problem {
                Some(ReviewProblem::OfficeUnverified) => Some("Office unverified"),
                Some(ReviewProblem::CreateFailed) => Some("Create failed"),
                Some(ReviewProblem::StorageFailed) => Some("Storage failed"),
                Some(ReviewProblem::EditUnconfirmed) => Some("Edit unconfirmed"),
                Some(ReviewProblem::EditFailed) => Some("Edit failed"),
                Some(ReviewProblem::OldOfficeCleanupFailed) => Some("Old Office cleanup failed"),
                None if submission.status != ReviewStatus::Pending => Some("Cleanup needed"),
                None if submission
                    .post
                    .is_some_and(|post| post.channel_id != office_id.get()) =>
                {
                    Some("Office changed")
                }
                None if submission.post.is_none()
                    || submission.rendered_status != Some(ReviewStatus::Pending) =>
                {
                    Some("Post needed")
                }
                None => None,
            };
            if let Some(label) = label {
                row.push_str(" — ");
                row.push_str(label);
            }
            row
        }),
    )
}

async fn member_status(http: &Http, guild_id: GuildId, user_id: UserId) -> MemberStatus {
    match http.get_member(guild_id, user_id).await {
        Ok(member) if member.user.id == user_id && !member.user.bot && !member.user.system => {
            MemberStatus::Human
        }
        Ok(_) => MemberStatus::NotCurrentHuman,
        Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
            if response.error.code == 10007 =>
        {
            MemberStatus::NotCurrentHuman
        }
        Err(_) => MemberStatus::Unavailable,
    }
}

impl StaffReply {
    fn message(&self) -> String {
        match self {
            Self::ApprovalThreshold(count) => return format!("Approval Threshold: {count}."),
            Self::InvalidApprovalThreshold => "Approval Threshold must be a positive whole number.",
            Self::Review(_) => "Pending Scheme Submissions",
            Self::Report(_) => REPORT_HEADING,
            Self::Denied => "Only League Admins can use this command in the League Office.",
            Self::UnknownTeam => "Unknown Team. Choose a Team from autocomplete.",
            Self::NotCurrentHuman => "Choose a current human member of this server.",
            Self::MemberLookupUnavailable => "Couldn't verify server membership. Try again.",
            Self::RecoveryUnavailable => {
                "Couldn't complete Team recovery. Try again; some posts may still need recovery."
            }
            Self::Assign(AssignOutcome::Assigned) => "Team assigned.",
            Self::Assign(AssignOutcome::AlreadyAssigned) => "That member already holds this Team.",
            Self::Assign(AssignOutcome::Occupied) => {
                "This Team is already assigned. Unassign it before assigning it to someone else."
            }
            Self::Unassign(UnassignOutcome::Unassigned { .. }) => "Team unassigned.",
            Self::UnassignedNeedsCleanup => {
                "Team unassigned, but a Review Post still needs cleanup."
            }
            Self::Unassign(UnassignOutcome::AlreadyUnassigned) => {
                "This Team is already unassigned."
            }
        }
        .to_owned()
    }
}

pub(crate) struct Handler {
    ids: DiscordIds,
    league: Arc<Mutex<League>>,
    cdn: reqwest::Client,
    uploads: tokio::sync::Semaphore,
    review_gate: tokio::sync::Mutex<()>,
    non_retrying_http: Http,
}

impl Handler {
    pub(crate) fn new(
        ids: DiscordIds,
        league: Arc<Mutex<League>>,
        non_retrying_http: Http,
    ) -> anyhow::Result<Self> {
        let cdn = attachment::cdn_client_builder()
            .build()
            .map_err(|_| anyhow!("cannot initialize image download client"))?;
        Ok(Self {
            ids,
            league,
            cdn,
            uploads: tokio::sync::Semaphore::new(2),
            review_gate: tokio::sync::Mutex::new(()),
            non_retrying_http,
        })
    }

    async fn submit(
        &self,
        http: &Http,
        interaction: &CommandInteraction,
        context: SubmitContext,
    ) -> serenity::Result<()> {
        let action = submit_action(&interaction.data);
        let immediate = if !permits_submit(&self.ids, context) {
            Some("Submit Scheme Cards in the configured bot channel.")
        } else if action.is_none() {
            Some("Choose a Team and one screenshot to submit.")
        } else {
            None
        };
        if let Some(message) = immediate {
            return interaction
                .create_response(
                    http,
                    CreateInteractionResponse::Message(
                        CreateInteractionResponseMessage::new()
                            .content(message)
                            .ephemeral(true)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    ),
                )
                .await;
        }
        let Some(action) = action else {
            return Ok(());
        };
        interaction.defer_ephemeral(http).await?;
        let transport = DiscordReviewTransport {
            http,
            non_retrying_http: &self.non_retrying_http,
            ids: &self.ids,
        };
        let reviews = ReviewDelivery {
            league: &self.league,
            gate: &self.review_gate,
            transport: &transport,
            office_id: self.ids.office_channel_id,
        };
        let reply = execute_submit(
            &self.ids,
            context,
            action,
            interaction.id.get(),
            &reviews,
            &self.uploads,
            |target| attachment::load_image(&self.cdn, target),
        )
        .await;
        let message = match &reply {
            Ok(reply) => reply.message(),
            Err(_) => {
                tracing::error!("Scheme Submission database operation failed");
                "Couldn't save the Scheme Card. Please try uploading again."
            }
        };
        interaction
            .edit_response(
                http,
                EditInteractionResponse::new()
                    .content(message)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await?;
        Ok(())
    }

    async fn command(
        &self,
        http: &Http,
        interaction: &CommandInteraction,
        staff: StaffContext<'_>,
    ) -> serenity::Result<()> {
        let action = staff_action(&interaction.data);
        let immediate = if !permits_staff(&self.ids, staff) {
            Some(StaffReply::Denied.message())
        } else if action.is_none() {
            Some("Invalid League Office command.".to_owned())
        } else {
            None
        };
        if let Some(message) = immediate {
            return interaction
                .create_response(
                    http,
                    CreateInteractionResponse::Message(
                        CreateInteractionResponseMessage::new()
                            .content(message)
                            .ephemeral(true)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    ),
                )
                .await;
        }
        let Some(action) = action else { return Ok(()) };
        interaction.defer_ephemeral(http).await?;
        let transport = DiscordReviewTransport {
            http,
            non_retrying_http: &self.non_retrying_http,
            ids: &self.ids,
        };
        let reviews = ReviewDelivery {
            league: &self.league,
            gate: &self.review_gate,
            transport: &transport,
            office_id: self.ids.office_channel_id,
        };
        let reply = execute_staff(&self.ids, staff, action, &reviews, |guild, user| {
            member_status(http, guild, user)
        })
        .await;
        let pages = match reply {
            Ok(StaffReply::Review(pages) | StaffReply::Report(pages)) => pages,
            Ok(reply) => {
                if reply == StaffReply::MemberLookupUnavailable {
                    tracing::warn!("Discord member lookup unavailable");
                }
                vec![reply.message()]
            }
            Err(_) => {
                tracing::error!("League Office database operation failed");
                vec![
                    match action {
                        StaffAction::Approvals { .. } => {
                            "Couldn't access the Approval Threshold. Try again."
                        }
                        StaffAction::Review { .. } => {
                            "Couldn't list pending Scheme Submissions. Try again."
                        }
                        StaffAction::Report => "Couldn't load Last Submission Dates. Try again.",
                        StaffAction::Assign { .. } | StaffAction::Unassign { .. } => {
                            "Couldn't save the Team Assignment change. Try again."
                        }
                    }
                    .to_owned(),
                ]
            }
        };
        interaction
            .edit_response(
                http,
                EditInteractionResponse::new()
                    .content(&pages[0])
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await?;
        for page in pages.iter().skip(1) {
            interaction
                .create_followup(
                    http,
                    CreateInteractionResponseFollowup::new()
                        .content(page)
                        .ephemeral(true)
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await?;
        }
        Ok(())
    }
}

#[async_trait]
impl EventHandler for Handler {
    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        let (interaction, is_autocomplete) = match interaction {
            Interaction::Command(interaction) => (interaction, false),
            Interaction::Autocomplete(interaction) => (interaction, true),
            Interaction::Component(interaction) => {
                let result = if interaction.data.custom_id.starts_with("scheme:approve:") {
                    self.approve(ctx.http.as_ref(), &interaction).await
                } else if interaction.data.custom_id.starts_with("scheme:reject:") {
                    self.open_rejection(ctx.http.as_ref(), &interaction).await
                } else {
                    return;
                };
                if result.is_err() {
                    tracing::warn!("couldn't respond to a League interaction");
                }
                return;
            }
            Interaction::Modal(interaction) => {
                if interaction
                    .data
                    .custom_id
                    .starts_with("scheme:reject-confirm:")
                    && self
                        .confirm_rejection(ctx.http.as_ref(), &interaction)
                        .await
                        .is_err()
                {
                    tracing::warn!("couldn't respond to a League interaction");
                }
                return;
            }
            _ => return,
        };
        if interaction.data.name != "league" && interaction.data.name != "scheme" {
            return;
        }
        let submit = SubmitContext {
            guild_id: interaction.guild_id,
            channel_id: interaction.channel_id,
            member_id: interaction.member.as_ref().map(|member| member.user.id),
        };
        let staff = StaffContext {
            guild_id: interaction.guild_id,
            channel_id: interaction.channel_id,
            channel: interaction
                .channel
                .as_ref()
                .map(|channel| (channel.id, channel.kind)),
            role_ids: interaction
                .member
                .as_ref()
                .map(|member| member.roles.as_slice()),
        };
        let http = ctx.http.as_ref();
        let result = if is_autocomplete {
            let mut response = CreateAutocompleteResponse::new();
            if interaction.data.name == "league"
                && matches!(
                    league_options(&interaction.data),
                    Some(("assign" | "unassign" | "review", _))
                )
                && let Some(option) = interaction.data.autocomplete()
                && option.name == "team"
                && option.kind == CommandOptionType::String
            {
                for team in staff_choices(&self.ids, staff, option.value) {
                    response = response.add_string_choice(team.name, team.key);
                }
            }
            if interaction.data.name == "scheme"
                && submit_options(&interaction.data).is_some()
                && let Some(option) = interaction.data.autocomplete()
                && option.name == "team"
                && option.kind == CommandOptionType::String
            {
                for team in submit_choices(&self.ids, submit, option.value) {
                    response = response.add_string_choice(team.name, team.key);
                }
            }
            if interaction.data.name == "scheme" {
                for team in view_choices(
                    &self.ids,
                    ViewContext::from(&interaction),
                    &interaction.data,
                ) {
                    response = response.add_string_choice(team.name, team.key);
                }
            }
            interaction
                .create_response(http, CreateInteractionResponse::Autocomplete(response))
                .await
        } else if interaction.data.name == "league" {
            self.command(http, &interaction, staff).await
        } else if matches!(scheme_options(&interaction.data), Some(("view", _))) {
            self.view(http, &interaction).await
        } else {
            self.submit(http, &interaction, submit).await
        };
        if result.is_err() {
            tracing::warn!(is_autocomplete, "couldn't respond to a League interaction");
        }
    }
}
