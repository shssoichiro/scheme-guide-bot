#[cfg(test)]
pub(super) mod tests;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context as _, anyhow};
use serenity::{
    all::{
        ActionRowComponent, ButtonStyle, ChannelId, ComponentInteraction,
        ComponentInteractionDataKind, ComponentType, CreateActionRow, CreateAllowedMentions,
        CreateButton, CreateInputText, CreateInteractionResponse, CreateMessage, CreateModal,
        EditInteractionResponse, EditMessage, Http, HttpError, InputTextStyle, MessageFlags,
        MessageId, ModalInteraction, UserId,
    },
    async_trait,
};

use super::{
    DiscordIds, Handler, StaffContext, attachment::scheme_card_attachment, check_office, league_db,
    permits_staff, private_message,
};
use crate::{
    catalog::{Team, find_team},
    league::{
        League,
        review::{
            ApprovalOutcome, DecisionRecipient, ReviewPost, ReviewProblem, ReviewStatus,
            StoredImage,
        },
    },
};

pub(super) struct ReviewEdit {
    pub(super) content: String,
    pub(super) image: Option<StoredImage>,
    pub(super) pending_submission_id: Option<i64>,
}

#[derive(Clone, Copy)]
struct ReviewClick {
    submission_id: i64,
    post: ReviewPost,
    reviewer_id: u64,
}

fn review_button(
    ids: &DiscordIds,
    interaction: &ComponentInteraction,
    prefix: &str,
) -> Option<ReviewClick> {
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
    if !permits_staff(ids, staff)
        || interaction.message.channel_id != interaction.channel_id
        || !matches!(interaction.data.kind, ComponentInteractionDataKind::Button)
    {
        return None;
    }
    let suffix = interaction.data.custom_id.strip_prefix(prefix)?;
    let id = suffix
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == suffix)?;
    let member = interaction.member.as_ref()?;
    Some(ReviewClick {
        submission_id: id,
        post: ReviewPost {
            channel_id: interaction.channel_id.get(),
            message_id: interaction.message.id.get(),
        },
        reviewer_id: member.user.id.get(),
    })
}

struct RejectionConfirmation {
    submission_id: i64,
    post: ReviewPost,
    reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum RejectionReceipt {
    ClosedOrStale,
    Rejected { needs_recovery: bool },
}

fn rejection_modal(submission_id: i64, message_id: u64) -> CreateInteractionResponse {
    CreateInteractionResponse::Modal(
        CreateModal::new(
            format!("scheme:reject-confirm:{submission_id}:{message_id}"),
            "Reject Scheme Submission",
        )
        .components(vec![CreateActionRow::InputText(
            CreateInputText::new(InputTextStyle::Short, "Reason (optional)", "reason")
                .required(false)
                .max_length(300),
        )]),
    )
}

fn rejection_confirmation(
    ids: &DiscordIds,
    interaction: &ModalInteraction,
) -> Result<RejectionConfirmation, &'static str> {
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
    if !permits_staff(ids, staff) {
        return Err("Only League Admins can reject in the current League Office.");
    }
    let stale = "This Review Post is closed or no longer current.";
    let message = interaction.message.as_ref().ok_or(stale)?;
    if message.channel_id != interaction.channel_id {
        return Err(stale);
    }
    let (submission, message_id) = interaction
        .data
        .custom_id
        .strip_prefix("scheme:reject-confirm:")
        .and_then(|s| s.split_once(':'))
        .ok_or(stale)?;
    let submission_id = submission
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == submission)
        .ok_or(stale)?;
    let message_id = message_id
        .parse::<u64>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == message_id)
        .ok_or(stale)?;
    if message.id.get() != message_id {
        return Err(stale);
    }
    let malformed = "Couldn't read the rejection form. Open Reject again.";
    let [row] = interaction.data.components.as_slice() else {
        return Err(malformed);
    };
    let [ActionRowComponent::InputText(input)] = row.components.as_slice() else {
        return Err(malformed);
    };
    if row.kind != ComponentType::ActionRow || input.custom_id != "reason" {
        return Err(malformed);
    }
    let reason = input.value.as_deref().unwrap_or("");
    if reason.chars().count() > 300 {
        return Err("Keep the rejection reason to 300 characters or fewer.");
    }
    let reason = reason.trim();
    Ok(RejectionConfirmation {
        submission_id,
        post: ReviewPost {
            channel_id: interaction.channel_id.get(),
            message_id,
        },
        reason: (!reason.is_empty()).then(|| reason.to_owned()),
    })
}

async fn execute_reject(
    confirmation: RejectionConfirmation,
    reviews: &ReviewDelivery<'_, impl ReviewTransport>,
) -> anyhow::Result<RejectionReceipt> {
    let guard = reviews.gate.lock().await;
    let id = confirmation.submission_id;
    let post = confirmation.post;
    let Some(recipient) = reviews.db(move |db| db.reject_submission(id, post)).await? else {
        return Ok(RejectionReceipt::ClosedOrStale);
    };
    let needs_recovery = reviews.project_locked(id, &guard).await == DeliveryOutcome::NeedsRecovery;
    drop(guard);
    reviews
        .notify_decision(id, &recipient, "rejected", confirmation.reason.as_deref())
        .await;
    Ok(RejectionReceipt::Rejected { needs_recovery })
}

struct ApprovalReceipt {
    outcome: ApprovalOutcome,
    needs_recovery: bool,
}

impl ApprovalReceipt {
    fn message(&self) -> String {
        let message = match self.outcome {
            ApprovalOutcome::Recorded { count, threshold } => {
                format!("Approval saved ({count}/{threshold} approvals).")
            }
            ApprovalOutcome::Approved(_) => "Approval saved. Scheme Card approved.".to_owned(),
            ApprovalOutcome::SelfApproval => {
                "You cannot approve your own Scheme Submission.".to_owned()
            }
            ApprovalOutcome::Duplicate => "You already approved this Scheme Submission.".to_owned(),
            ApprovalOutcome::ClosedOrStale => {
                "This Review Post is closed or no longer current.".to_owned()
            }
        };
        if self.needs_recovery {
            format!("{message} The Review Post needs recovery; use /league review team.")
        } else {
            message
        }
    }
}

async fn execute_approve(
    click: ReviewClick,
    reviews: &ReviewDelivery<'_, impl ReviewTransport>,
) -> anyhow::Result<ApprovalReceipt> {
    let guard = reviews.gate.lock().await;
    let outcome = reviews
        .db(move |db| db.approve_submission(click.submission_id, click.post, click.reviewer_id))
        .await?;
    let needs_recovery = if matches!(
        outcome,
        ApprovalOutcome::Recorded { .. } | ApprovalOutcome::Approved(_)
    ) {
        reviews.project_locked(click.submission_id, &guard).await == DeliveryOutcome::NeedsRecovery
    } else {
        false
    };
    drop(guard);
    if let ApprovalOutcome::Approved(recipient) = &outcome {
        reviews
            .notify_decision(click.submission_id, recipient, "approved", None)
            .await;
    }
    Ok(ApprovalReceipt {
        outcome,
        needs_recovery,
    })
}

impl Handler {
    pub(super) async fn approve(
        &self,
        http: &Http,
        interaction: &ComponentInteraction,
    ) -> serenity::Result<()> {
        let click = match review_button(&self.ids, interaction, "scheme:approve:") {
            Some(click) => click,
            None => {
                return interaction
                    .create_response(
                        http,
                        private_message(
                            "Only League Admins can approve in the current League Office.",
                        ),
                    )
                    .await;
            }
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
        let message = match execute_approve(click, &reviews).await {
            Ok(receipt) => receipt.message(),
            Err(_) => {
                tracing::error!("Scheme approval database operation failed");
                "Couldn't save the approval. Try again.".to_owned()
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

    pub(super) async fn open_rejection(
        &self,
        http: &Http,
        interaction: &ComponentInteraction,
    ) -> serenity::Result<()> {
        let response = match review_button(&self.ids, interaction, "scheme:reject:") {
            Some(click) => rejection_modal(click.submission_id, click.post.message_id),
            None => private_message("Only League Admins can reject in the current League Office."),
        };
        interaction.create_response(http, response).await
    }

    pub(super) async fn confirm_rejection(
        &self,
        http: &Http,
        interaction: &ModalInteraction,
    ) -> serenity::Result<()> {
        let confirmation = match rejection_confirmation(&self.ids, interaction) {
            Ok(confirmation) => confirmation,
            Err(message) => {
                return interaction
                    .create_response(http, private_message(message))
                    .await;
            }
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
        let message = match execute_reject(confirmation, &reviews).await {
            Ok(RejectionReceipt::ClosedOrStale) => {
                "This Review Post is closed or no longer current."
            }
            Ok(RejectionReceipt::Rejected {
                needs_recovery: false,
            }) => "Scheme Submission rejected.",
            Ok(RejectionReceipt::Rejected {
                needs_recovery: true,
            }) => {
                "Scheme Submission rejected. The Review Post needs recovery; use /league review team."
            }
            Err(_) => {
                tracing::error!("Scheme rejection database operation failed");
                "Couldn't save the rejection. Try again."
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditFailure {
    Missing,
    Unavailable,
    Unconfirmed,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DecisionDmFailure {
    Discord { status: u16, code: isize },
    RequestFailed,
    TimedOut,
}

#[async_trait]
pub(super) trait ReviewTransport: Sync {
    async fn verify_office(&self) -> bool;
    async fn create_placeholder(&self) -> Option<ReviewPost>;
    async fn edit(&self, post: ReviewPost, change: ReviewEdit) -> Result<(), EditFailure>;
    async fn send_decision_dm(
        &self,
        recipient_id: u64,
        message: CreateMessage,
    ) -> Result<(), DecisionDmFailure>;
}

pub(super) struct DiscordReviewTransport<'a> {
    pub(super) http: &'a Http,
    pub(super) non_retrying_http: &'a Http,
    pub(super) ids: &'a DiscordIds,
}

pub(crate) fn non_retrying_http(
    token: &str,
    client: reqwest::ClientBuilder,
) -> anyhow::Result<Http> {
    // SECURITY: A hidden rate-limit wait or retry would outlive the Office check.
    let client = client
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| anyhow!("cannot initialize preview client"))?;
    Ok(serenity::http::HttpBuilder::new(token)
        .client(client)
        .ratelimiter_disabled(true)
        .build())
}

fn review_placeholder() -> CreateMessage {
    CreateMessage::new()
        .content("Preparing a Review Post.")
        .allowed_mentions(CreateAllowedMentions::new())
}

fn decision_dm_message(
    team_key: &str,
    decision: &'static str,
    reason: Option<&str>,
) -> CreateMessage {
    let team = find_team(team_key).map_or("Unknown Team", |team| team.name);
    let mut content = format!("{team} — Scheme Submission {decision}.");
    if let Some(reason) = reason {
        content.push_str("\nReason: ");
        content.push_str(reason);
    }
    CreateMessage::new()
        .content(content)
        .allowed_mentions(CreateAllowedMentions::new())
        .flags(MessageFlags::SUPPRESS_EMBEDS)
}

fn review_edit_message(change: ReviewEdit) -> EditMessage {
    let message = EditMessage::new()
        .content(change.content)
        .allowed_mentions(CreateAllowedMentions::new())
        .embeds(Vec::new())
        .components(Vec::new())
        .remove_all_attachments();
    match change.image {
        Some(image) => {
            let message = message.new_attachment(scheme_card_attachment(image));
            if let Some(id) = change.pending_submission_id.filter(|id| *id > 0) {
                message.components(vec![CreateActionRow::Buttons(vec![
                    CreateButton::new(format!("scheme:approve:{id}"))
                        .label("Approve")
                        .style(ButtonStyle::Primary),
                    CreateButton::new(format!("scheme:reject:{id}"))
                        .label("Reject")
                        .style(ButtonStyle::Danger),
                ])])
            } else {
                message
            }
        }
        None => message,
    }
}

fn is_missing_review_post(status: u16, code: isize) -> bool {
    status == 404 && matches!(code, 10008 | 10003)
}

#[async_trait]
impl ReviewTransport for DiscordReviewTransport<'_> {
    async fn send_decision_dm(
        &self,
        recipient_id: u64,
        message: CreateMessage,
    ) -> Result<(), DecisionDmFailure> {
        UserId::new(recipient_id)
            .direct_message(self.non_retrying_http, message)
            .await
            .map(|_| ())
            .map_err(|error| match error {
                serenity::Error::Http(HttpError::UnsuccessfulRequest(response)) => {
                    DecisionDmFailure::Discord {
                        status: response.status_code.as_u16(),
                        code: response.error.code,
                    }
                }
                _ => DecisionDmFailure::RequestFailed,
            })
    }
    async fn verify_office(&self) -> bool {
        async {
            let guild = self.ids.guild_id.to_partial_guild(self.http).await?;
            let user = self.http.get_current_user().await?;
            let bot = self.http.get_member(self.ids.guild_id, user.id).await?;
            anyhow::ensure!(
                bot.user.id == user.id && bot.user.bot,
                "invalid bot identity"
            );
            let office = self
                .http
                .get_channel(self.ids.office_channel_id)
                .await?
                .guild()
                .context("invalid Office channel")?;
            check_office(self.ids, &guild, &bot, &office)
        }
        .await
        .is_ok()
    }

    async fn create_placeholder(&self) -> Option<ReviewPost> {
        let message = self
            .ids
            .office_channel_id
            .send_message(self.http, review_placeholder())
            .await
            .ok()?;
        Some(ReviewPost {
            channel_id: message.channel_id.get(),
            message_id: message.id.get(),
        })
    }

    async fn edit(&self, post: ReviewPost, change: ReviewEdit) -> Result<(), EditFailure> {
        let http = if change.image.is_some() {
            self.non_retrying_http
        } else {
            self.http
        };
        ChannelId::new(post.channel_id)
            .edit_message(
                http,
                MessageId::new(post.message_id),
                review_edit_message(change),
            )
            .await
            .map(|_| ())
            .map_err(|error| match error {
                serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
                    if is_missing_review_post(
                        response.status_code.as_u16(),
                        response.error.code,
                    ) =>
                {
                    EditFailure::Missing
                }
                serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
                    if response.status_code.is_client_error()
                        && response.status_code != reqwest::StatusCode::REQUEST_TIMEOUT =>
                {
                    EditFailure::Unavailable
                }
                // Transport failures and server errors may follow a successful edit.
                _ => EditFailure::Unconfirmed,
            })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DeliveryOutcome {
    Updated,
    NoPostNeeded,
    NeedsRecovery,
}

pub(super) struct RecoverySummary {
    pub(super) completed: usize,
    pub(super) failed: usize,
    pub(super) deferred: usize,
}

pub(super) struct ReviewDelivery<'a, D> {
    pub(super) league: &'a Arc<Mutex<League>>,
    pub(super) gate: &'a tokio::sync::Mutex<()>,
    pub(super) transport: &'a D,
    pub(super) office_id: ChannelId,
}

impl<D: ReviewTransport> ReviewDelivery<'_, D> {
    pub(super) async fn notify_decision(
        &self,
        submission_id: i64,
        recipient: &DecisionRecipient,
        decision: &'static str,
        reason: Option<&str>,
    ) {
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            self.transport.send_decision_dm(
                recipient.member_id,
                decision_dm_message(&recipient.team_key, decision, reason),
            ),
        )
        .await
        .unwrap_or(Err(DecisionDmFailure::TimedOut));
        if let Err(failure) = result {
            tracing::warn!(
                submission_id,
                recipient_id = recipient.member_id,
                decision,
                ?failure,
                "Scheme decision DM failed"
            );
        }
    }
    async fn verify_office(&self) -> bool {
        tokio::time::timeout(Duration::from_secs(5), self.transport.verify_office())
            .await
            .unwrap_or(false)
    }

    async fn create_placeholder(&self) -> Option<ReviewPost> {
        tokio::time::timeout(Duration::from_secs(5), self.transport.create_placeholder())
            .await
            .ok()
            .flatten()
    }

    async fn edit(&self, post: ReviewPost, change: ReviewEdit) -> Result<(), EditFailure> {
        tokio::time::timeout(Duration::from_secs(5), self.transport.edit(post, change))
            .await
            .unwrap_or(Err(EditFailure::Unconfirmed))
    }

    pub(super) async fn recover_team(
        &self,
        team: &'static Team,
    ) -> anyhow::Result<RecoverySummary> {
        let guard = self.gate.lock().await;
        let entries = self.db(move |db| db.review_queue(Some(team))).await?;
        let mut summary = RecoverySummary {
            completed: 0,
            failed: 0,
            deferred: 0,
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        for entry in entries {
            if tokio::time::Instant::now() >= deadline {
                summary.deferred += 1;
                continue;
            }
            match self.project_locked(entry.submission_id, &guard).await {
                DeliveryOutcome::Updated | DeliveryOutcome::NoPostNeeded => summary.completed += 1,
                DeliveryOutcome::NeedsRecovery => summary.failed += 1,
            }
        }
        Ok(summary)
    }

    pub(super) async fn db<R: Send + 'static>(
        &self,
        work: impl FnOnce(&mut League) -> rusqlite::Result<R> + Send + 'static,
    ) -> anyhow::Result<R> {
        league_db(self.league, work).await
    }

    async fn problem(&self, id: i64, issue: ReviewProblem) -> DeliveryOutcome {
        if self
            .db(move |db| db.record_review_problem(id, issue))
            .await
            .is_err()
        {
            tracing::error!(submission_id = id, "review problem bookkeeping failed");
            if issue != ReviewProblem::StorageFailed
                && self
                    .db(move |db| db.record_review_problem(id, ReviewProblem::StorageFailed))
                    .await
                    .is_err()
            {
                tracing::error!(submission_id = id, "review storage failure marker failed");
            }
        }
        DeliveryOutcome::NeedsRecovery
    }

    async fn storage_failed(&self, id: i64) -> DeliveryOutcome {
        tracing::error!(submission_id = id, "review bookkeeping failed");
        self.problem(id, ReviewProblem::StorageFailed).await
    }

    pub(super) async fn project_locked(
        &self,
        id: i64,
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> DeliveryOutcome {
        let entry = match self.db(move |db| db.review_entry(id)).await {
            Ok(Some(entry)) => entry,
            Ok(None) => return DeliveryOutcome::NoPostNeeded,
            Err(_) => return self.storage_failed(id).await,
        };
        let team = find_team(&entry.team_key).map_or("Unknown Team", |team| team.name);
        if entry.status != ReviewStatus::Pending {
            let Some(post) = entry.post else {
                return DeliveryOutcome::NoPostNeeded;
            };
            if entry.rendered_status == Some(entry.status) && entry.problem.is_none() {
                return DeliveryOutcome::NoPostNeeded;
            }
            let label = match entry.status {
                ReviewStatus::Approved => "Approved",
                ReviewStatus::Rejected => "Rejected",
                ReviewStatus::Superseded => "Superseded",
                ReviewStatus::AssignmentEnded => "Assignment ended",
                ReviewStatus::Pending => unreachable!(),
            };
            match self
                .edit(
                    post,
                    ReviewEdit {
                        content: if entry.status == ReviewStatus::Approved {
                            format!(
                                "{team} — {label} ({}/{} approvals)",
                                entry.approval_count, entry.approval_threshold
                            )
                        } else {
                            format!("{team} — {label}")
                        },
                        image: None,
                        pending_submission_id: None,
                    },
                )
                .await
            {
                Ok(()) => {
                    let status = entry.status;
                    return if self
                        .db(move |db| db.mark_review_rendered(id, status))
                        .await
                        .is_ok()
                    {
                        if entry.problem == Some(ReviewProblem::EditUnconfirmed) {
                            DeliveryOutcome::NeedsRecovery
                        } else {
                            DeliveryOutcome::Updated
                        }
                    } else {
                        self.storage_failed(id).await
                    };
                }
                Err(EditFailure::Missing) => {
                    return if self.db(move |db| db.forget_review_post(id)).await.is_ok() {
                        DeliveryOutcome::NoPostNeeded
                    } else {
                        self.storage_failed(id).await
                    };
                }
                Err(EditFailure::Unavailable | EditFailure::Unconfirmed) => {
                    return self.problem(id, ReviewProblem::EditFailed).await;
                }
            }
        }

        let mut post = entry.post;
        let mut prior_uncertain = entry.problem == Some(ReviewProblem::EditUnconfirmed);
        if let Some(old) = post.filter(|post| post.channel_id != self.office_id.get()) {
            let content = if prior_uncertain {
                format!(
                    "{team} — Review Post needs cleanup before it can move to the current League Office."
                )
            } else {
                format!("{team} — Review moved to the current League Office.")
            };
            match self
                .edit(
                    old,
                    ReviewEdit {
                        content,
                        image: None,
                        pending_submission_id: None,
                    },
                )
                .await
            {
                Ok(()) if prior_uncertain => {
                    return DeliveryOutcome::NeedsRecovery;
                }
                Ok(()) | Err(EditFailure::Missing) => {
                    if self.db(move |db| db.forget_review_post(id)).await.is_err() {
                        return self.storage_failed(id).await;
                    }
                    post = None;
                    prior_uncertain = false;
                }
                Err(EditFailure::Unavailable | EditFailure::Unconfirmed) => {
                    return self
                        .problem(id, ReviewProblem::OldOfficeCleanupFailed)
                        .await;
                }
            }
        }
        let mut existing = post.is_some();
        loop {
            if post.is_none() {
                if !self.verify_office().await {
                    return self.problem(id, ReviewProblem::OfficeUnverified).await;
                }
                let Some(created) = self.create_placeholder().await else {
                    return self.problem(id, ReviewProblem::CreateFailed).await;
                };
                if created.channel_id != self.office_id.get() || created.message_id == 0 {
                    return self.problem(id, ReviewProblem::CreateFailed).await;
                }
                if self
                    .db(move |db| db.track_review_post(id, created))
                    .await
                    .is_err()
                {
                    return self.storage_failed(id).await;
                }
                post = Some(created);
                existing = false;
            }
            let target = post.expect("tracked post");
            let image = match self.db(move |db| db.review_image(id)).await {
                Ok(Some(image)) => image,
                _ => return self.storage_failed(id).await,
            };
            if self
                .db(move |db| db.record_review_problem(id, ReviewProblem::EditUnconfirmed))
                .await
                .is_err()
            {
                return self.storage_failed(id).await;
            }
            if !self.verify_office().await {
                return if self
                    .db(move |db| {
                        db.finish_review_attempt(
                            id,
                            prior_uncertain,
                            false,
                            Some(ReviewProblem::OfficeUnverified),
                        )
                    })
                    .await
                    .is_ok()
                {
                    DeliveryOutcome::NeedsRecovery
                } else {
                    self.storage_failed(id).await
                };
            }
            let change = ReviewEdit {
                content: format!(
                    "{team} — <@{}> — {}/{} approvals",
                    entry.member_id, entry.approval_count, entry.approval_threshold
                ),
                image: Some(image),
                pending_submission_id: Some(id),
            };
            match self.edit(target, change).await {
                Ok(()) => {
                    return if self
                        .db(move |db| db.finish_review_attempt(id, prior_uncertain, true, None))
                        .await
                        .is_ok()
                    {
                        if prior_uncertain {
                            DeliveryOutcome::NeedsRecovery
                        } else {
                            DeliveryOutcome::Updated
                        }
                    } else {
                        self.storage_failed(id).await
                    };
                }
                Err(EditFailure::Unavailable) => {
                    return if self
                        .db(move |db| {
                            db.finish_review_attempt(
                                id,
                                prior_uncertain,
                                false,
                                Some(ReviewProblem::EditFailed),
                            )
                        })
                        .await
                        .is_ok()
                    {
                        DeliveryOutcome::NeedsRecovery
                    } else {
                        self.storage_failed(id).await
                    };
                }
                Err(EditFailure::Unconfirmed) => return DeliveryOutcome::NeedsRecovery,
                Err(EditFailure::Missing) => {
                    if self.db(move |db| db.forget_review_post(id)).await.is_err() {
                        return self.storage_failed(id).await;
                    }
                    if !existing {
                        return self.problem(id, ReviewProblem::EditFailed).await;
                    }
                    post = None;
                    prior_uncertain = false;
                }
            }
        }
    }
}
