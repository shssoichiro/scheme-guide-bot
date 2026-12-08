use super::{
    DiscordIds,
    attachment::{DownloadTarget, MediaError, validate_attachment},
    review::{DeliveryOutcome, ReviewDelivery, ReviewTransport},
};
use crate::{
    catalog::{Team, autocomplete, find_team},
    league::{SubmissionImage, UploadOutcome},
};
use serenity::all::{
    Attachment, ChannelId, CommandData, CommandDataOption, CommandDataOptionValue,
    CommandOptionType, CreateCommand, CreateCommandOption, GuildId, UserId,
};
use std::future::Future;
use tokio::sync::Semaphore;

#[derive(Clone, Copy)]
pub(super) struct SubmitContext {
    pub guild_id: Option<GuildId>,
    pub channel_id: ChannelId,
    pub member_id: Option<UserId>,
}

#[derive(Clone, Copy)]
pub(super) struct SubmitAction<'a> {
    pub team_key: &'a str,
    pub attachment: &'a Attachment,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SubmitReply {
    Accepted,
    SavedNeedsRecovery,
    Replay,
    AssignmentChanged,
    Denied,
    UnknownTeam,
    NotAssignee,
    InvalidAttachment,
    DownloadFailed,
    OutputTooLarge,
    ProcessingFailed,
    Busy,
}

impl SubmitReply {
    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::Accepted => "Scheme Card saved for review.",
            Self::SavedNeedsRecovery => {
                "Scheme Card saved, but its Review Post needs staff recovery."
            }
            Self::Replay => "This upload was already processed.",
            Self::AssignmentChanged => {
                "Your Team Assignment changed. Check the assignment and upload again."
            }
            Self::Denied => "Submit Scheme Cards in the configured bot channel.",
            Self::UnknownTeam => "Unknown Team. Choose a Team from autocomplete.",
            Self::NotAssignee => "Only the current Team assignee can upload a Scheme Card.",
            Self::InvalidAttachment => {
                "Choose a supported, readable image up to 10 MiB and try again."
            }
            Self::DownloadFailed => "Couldn't download the image. Please try uploading again.",
            Self::OutputTooLarge => {
                "The optimized PNG is over 10 MiB. Upload a smaller screenshot."
            }
            Self::ProcessingFailed => "Couldn't process the image. Try uploading it again.",
            Self::Busy => "The bot is processing other uploads. Please try again shortly.",
        }
    }
}

pub(crate) fn scheme_command() -> CreateCommand {
    let team = || {
        CreateCommandOption::new(CommandOptionType::String, "team", "Dynasty Team")
            .required(true)
            .set_autocomplete(true)
    };
    CreateCommand::new("scheme")
        .description("Submit or view a Scheme Card")
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "submit",
                "Submit a Scheme Card",
            )
            .add_sub_option(team())
            .add_sub_option(
                CreateCommandOption::new(
                    CommandOptionType::Attachment,
                    "screenshot",
                    "Scheme Card screenshot",
                )
                .required(true),
            ),
        )
        .add_option(
            CreateCommandOption::new(
                CommandOptionType::SubCommand,
                "view",
                "View an Active Scheme Card",
            )
            .add_sub_option(team()),
        )
}

pub(super) fn scheme_options(data: &CommandData) -> Option<(&str, &[CommandDataOption])> {
    let [command] = data.options.as_slice() else {
        return None;
    };
    match (&*command.name, &command.value) {
        (name @ ("submit" | "view"), CommandDataOptionValue::SubCommand(options)) => {
            Some((name, options))
        }
        _ => None,
    }
}

pub(super) fn submit_options(data: &CommandData) -> Option<&[CommandDataOption]> {
    match scheme_options(data)? {
        ("submit", options) => Some(options),
        _ => None,
    }
}
pub(super) fn submit_action(data: &CommandData) -> Option<SubmitAction<'_>> {
    let options = submit_options(data)?;
    if options.len() != 2 || data.resolved.attachments.len() != 1 {
        return None;
    }
    let team = options.iter().find(|option| option.name == "team")?;
    let screenshot = options.iter().find(|option| option.name == "screenshot")?;
    let CommandDataOptionValue::String(team_key) = &team.value else {
        return None;
    };
    let CommandDataOptionValue::Attachment(id) = screenshot.value else {
        return None;
    };
    Some(SubmitAction {
        team_key,
        attachment: data.resolved.attachments.get(&id)?,
    })
}

pub(super) fn permits_submit(ids: &DiscordIds, ctx: SubmitContext) -> bool {
    ctx.guild_id == Some(ids.guild_id)
        && ctx.channel_id == ids.bot_channel_id
        && ctx.member_id.is_some()
}

pub(super) fn submit_choices(
    ids: &DiscordIds,
    ctx: SubmitContext,
    query: &str,
) -> Vec<&'static Team> {
    if permits_submit(ids, ctx) {
        autocomplete(query)
    } else {
        Vec::new()
    }
}

pub(super) async fn execute_submit<F, Fut>(
    ids: &DiscordIds,
    ctx: SubmitContext,
    action: SubmitAction<'_>,
    upload_id: u64,
    reviews: &ReviewDelivery<'_, impl ReviewTransport>,
    slots: &Semaphore,
    load: F,
) -> anyhow::Result<SubmitReply>
where
    F: FnOnce(DownloadTarget) -> Fut + Send,
    Fut: Future<Output = Result<SubmissionImage, MediaError>> + Send,
{
    if !permits_submit(ids, ctx) {
        return Ok(SubmitReply::Denied);
    }
    let Some(team) = find_team(action.team_key) else {
        return Ok(SubmitReply::UnknownTeam);
    };
    let Some(member) = ctx.member_id else {
        return Ok(SubmitReply::Denied);
    };
    let (replay, assignment) = reviews
        .db(move |league| {
            Ok((
                league.has_upload(upload_id)?,
                league.current_assignment_for(team, member.get())?,
            ))
        })
        .await?;
    if replay {
        return Ok(SubmitReply::Replay);
    }
    let Some(assignment) = assignment else {
        return Ok(SubmitReply::NotAssignee);
    };
    let target = match validate_attachment(action.attachment) {
        Ok(target) => target,
        Err(_) => return Ok(SubmitReply::InvalidAttachment),
    };
    let Ok(_permit) = slots.try_acquire() else {
        return Ok(SubmitReply::Busy);
    };
    let image = match load(target).await {
        Ok(image) => image,
        Err(MediaError::Invalid) => return Ok(SubmitReply::InvalidAttachment),
        Err(MediaError::Unavailable) => return Ok(SubmitReply::DownloadFailed),
        Err(MediaError::OutputTooLarge) => return Ok(SubmitReply::OutputTooLarge),
        Err(MediaError::ProcessingFailed) => return Ok(SubmitReply::ProcessingFailed),
    };
    let guard = reviews.gate.lock().await;
    let outcome = reviews
        .db(move |league| {
            league.accept_submission(team, assignment, member.get(), upload_id, &image)
        })
        .await?;
    Ok(match outcome {
        UploadOutcome::Accepted {
            submission_id,
            superseded_submission_id,
        } => {
            if let Some(id) = superseded_submission_id {
                reviews.project_locked(id, &guard).await;
            }
            if reviews.project_locked(submission_id, &guard).await == DeliveryOutcome::Updated {
                SubmitReply::Accepted
            } else {
                SubmitReply::SavedNeedsRecovery
            }
        }
        UploadOutcome::Replay => SubmitReply::Replay,
        UploadOutcome::AssignmentChanged => SubmitReply::AssignmentChanged,
    })
}
