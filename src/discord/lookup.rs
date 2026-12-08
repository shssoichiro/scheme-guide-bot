use std::sync::{Arc, Mutex};

use serenity::all::{
    ChannelId, ChannelType, CommandData, CommandDataOption, CommandDataOptionValue,
    CommandInteraction, CommandOptionType, CreateAllowedMentions, EditInteractionResponse, GuildId,
    Http,
};

use super::submission::scheme_options;
use super::{DiscordIds, Handler, attachment::scheme_card_attachment, league_db, private_message};
use crate::{
    catalog::{Team, autocomplete, find_team},
    league::{
        League,
        review::{ActiveSchemeCard, StoredImage},
    },
};

#[derive(Clone, Copy)]
pub(super) struct ViewContext {
    pub guild_id: Option<GuildId>,
    pub channel_id: ChannelId,
    pub channel: Option<(ChannelId, ChannelType)>,
    pub has_member: bool,
}

impl From<&CommandInteraction> for ViewContext {
    fn from(interaction: &CommandInteraction) -> Self {
        Self {
            guild_id: interaction.guild_id,
            channel_id: interaction.channel_id,
            channel: interaction.channel.as_ref().map(|c| (c.id, c.kind)),
            has_member: interaction.member.is_some(),
        }
    }
}

fn permits_view(ids: &DiscordIds, ctx: ViewContext) -> bool {
    ctx.guild_id == Some(ids.guild_id)
        && ctx.channel_id == ids.bot_channel_id
        && ctx.channel == Some((ids.bot_channel_id, ChannelType::Text))
        && ctx.has_member
}

pub(super) fn view_team_key(data: &CommandData) -> Option<&str> {
    let (
        "view",
        [
            CommandDataOption {
                name,
                value: CommandDataOptionValue::String(key),
                ..
            },
        ],
    ) = scheme_options(data)?
    else {
        return None;
    };
    (name == "team").then_some(key)
}

pub(super) fn view_choices(
    ids: &DiscordIds,
    ctx: ViewContext,
    data: &CommandData,
) -> Vec<&'static Team> {
    if !permits_view(ids, ctx) {
        return Vec::new();
    }
    let Some((
        "view",
        [
            CommandDataOption {
                name,
                value:
                    CommandDataOptionValue::Autocomplete {
                        kind: CommandOptionType::String,
                        value,
                    },
                ..
            },
        ],
    )) = scheme_options(data)
    else {
        return Vec::new();
    };
    if name == "team" {
        autocomplete(value)
    } else {
        Vec::new()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ViewReply {
    Denied,
    UnknownTeam,
    Unassigned(&'static str),
    NoApprovedCard(&'static str),
    Card {
        team_name: &'static str,
        image: StoredImage,
    },
}

impl ViewReply {
    pub(super) fn into_edit(self) -> EditInteractionResponse {
        let (content, image) = match self {
            Self::Denied => (
                "View Scheme Cards in the configured bot channel.".to_owned(),
                None,
            ),
            Self::UnknownTeam => (
                "Unknown Team. Choose a Team from autocomplete.".to_owned(),
                None,
            ),
            Self::Unassigned(name) => (format!("{name} is unassigned."), None),
            Self::NoApprovedCard(name) => (
                format!("{name} is assigned but has no approved Scheme Card."),
                None,
            ),
            Self::Card { team_name, image } => {
                (format!("{team_name} — Active Scheme Card"), Some(image))
            }
        };
        let edit = EditInteractionResponse::new()
            .content(content)
            .allowed_mentions(CreateAllowedMentions::new());
        match image {
            Some(image) => edit.new_attachment(scheme_card_attachment(image)),
            None => edit,
        }
    }
}

pub(super) async fn execute_view(
    ids: &DiscordIds,
    ctx: ViewContext,
    team_key: &str,
    league: &Arc<Mutex<League>>,
) -> anyhow::Result<ViewReply> {
    if !permits_view(ids, ctx) {
        return Ok(ViewReply::Denied);
    }
    let Some(team) = find_team(team_key) else {
        return Ok(ViewReply::UnknownTeam);
    };
    Ok(
        match league_db(league, move |db| db.active_scheme_card(team)).await? {
            ActiveSchemeCard::Unassigned => ViewReply::Unassigned(team.name),
            ActiveSchemeCard::NoApprovedCard => ViewReply::NoApprovedCard(team.name),
            ActiveSchemeCard::Available(image) => ViewReply::Card {
                team_name: team.name,
                image,
            },
        },
    )
}

impl Handler {
    pub(super) async fn view(
        &self,
        http: &Http,
        interaction: &CommandInteraction,
    ) -> serenity::Result<()> {
        let ctx = ViewContext::from(interaction);
        if !permits_view(&self.ids, ctx) {
            return interaction
                .create_response(
                    http,
                    private_message("View Scheme Cards in the configured bot channel."),
                )
                .await;
        }
        let Some(team_key) = view_team_key(&interaction.data) else {
            return interaction
                .create_response(http, private_message("Choose a Team to view."))
                .await;
        };
        interaction.defer_ephemeral(http).await?;
        let reply = match execute_view(&self.ids, ctx, team_key, &self.league).await {
            Ok(reply) => reply.into_edit(),
            Err(_) => {
                tracing::error!("Active Scheme Card database operation failed");
                return interaction
                    .edit_response(
                        http,
                        EditInteractionResponse::new()
                            .content("Couldn't retrieve the Scheme Card. Try again.")
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
                    .map(|_| ());
            }
        };
        if interaction.edit_response(http, reply).await.is_err() {
            tracing::warn!("Active Scheme Card response delivery failed");
            interaction
                .edit_response(
                    http,
                    EditInteractionResponse::new()
                        .content("Couldn't retrieve the Scheme Card. Try again.")
                        .clear_attachments()
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await?;
        }
        Ok(())
    }
}
