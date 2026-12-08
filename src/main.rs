#![forbid(unsafe_code)]

mod catalog;
mod discord;
mod league;

use std::{
    env,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex},
};

use anyhow::{Context, anyhow, ensure};
use serenity::all::{ChannelId, ClientBuilder, GatewayIntents, GuildId, Http, RoleId};

use crate::{
    discord::{
        DiscordIds, Handler, league_command, non_retrying_http, scheme_command, validate_startup,
    },
    league::League,
};

struct Config {
    token: String,
    ids: DiscordIds,
    database_path: PathBuf,
}

impl Config {
    fn from_env() -> anyhow::Result<Self> {
        Self::read(|key| env::var(key).ok())
    }

    fn read(lookup: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let required = |key| {
            lookup(key)
                .filter(|value| !value.trim().is_empty())
                .with_context(|| format!("{key} is required"))
        };
        let snowflake = |key| -> anyhow::Result<u64> {
            let raw = required(key)?;
            let raw = raw.trim();
            ensure!(
                raw.bytes().all(|byte| byte.is_ascii_digit()),
                "{key} must be a nonzero Discord ID"
            );
            raw.parse()
                .ok()
                .filter(|&id| id != 0)
                .with_context(|| format!("{key} must be a nonzero Discord ID"))
        };
        let token = required("DISCORD_TOKEN")?.trim().to_owned();
        let ids = DiscordIds {
            guild_id: GuildId::new(snowflake("DISCORD_GUILD_ID")?),
            bot_channel_id: ChannelId::new(snowflake("DISCORD_BOT_CHANNEL_ID")?),
            office_channel_id: ChannelId::new(snowflake("DISCORD_LEAGUE_OFFICE_CHANNEL_ID")?),
            admin_role_id: RoleId::new(snowflake("DISCORD_LEAGUE_ADMIN_ROLE_ID")?),
        };
        ensure!(
            ids.bot_channel_id != ids.office_channel_id,
            "the bot channel and League Office must differ"
        );
        let database = required("DATABASE_PATH")?;
        ensure!(
            database.trim() != ":memory:" && !database.trim_start().starts_with("file:"),
            "DATABASE_PATH must be a persistent SQLite file path"
        );
        Ok(Self {
            token,
            ids,
            database_path: database.into(),
        })
    }
}

async fn run() -> anyhow::Result<()> {
    let Config {
        token,
        ids,
        database_path,
    } = Config::from_env()?;
    let http = Http::new(&token);
    let non_retrying_http = non_retrying_http(&token, reqwest::Client::builder())?;
    drop(token);
    validate_startup(&http, &ids).await?;

    let league =
        tokio::task::spawn_blocking(move || League::open(&database_path, ids.guild_id.get()))
            .await
            .context("League database initialization failed")??;
    let app = http
        .get_current_application_info()
        .await
        .map_err(|_| anyhow!("cannot read the Discord application ID"))?;
    http.set_application_id(app.id);
    ids.guild_id
        .create_command(&http, league_command())
        .await
        .map_err(|_| anyhow!("cannot register /league in the configured Discord server"))?;
    ids.guild_id
        .create_command(&http, scheme_command())
        .await
        .map_err(|_| anyhow!("cannot register /scheme in the configured Discord server"))?;

    let mut client = ClientBuilder::new_with_http(http, GatewayIntents::GUILDS)
        .event_handler(Handler::new(
            ids,
            Arc::new(Mutex::new(league)),
            non_retrying_http,
        )?)
        .await
        .map_err(|_| anyhow!("cannot initialize the Discord gateway client"))?;
    tracing::info!(guild_id = %ids.guild_id, "League Office commands registered");
    client
        .start()
        .await
        .map_err(|_| anyhow!("Discord gateway connection failed"))
}

#[tokio::main]
async fn main() -> ExitCode {
    let level = env::var("RUST_LOG")
        .ok()
        .and_then(|value| value.parse::<tracing::level_filters::LevelFilter>().ok())
        .unwrap_or(tracing::level_filters::LevelFilter::INFO);
    let filter = tracing_subscriber::EnvFilter::new(format!("scheme_guide_bot={level}"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Startup failed: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_requires_persistent_path_and_distinct_nonzero_ids() -> anyhow::Result<()> {
        let valid = [
            ("DISCORD_TOKEN", "test-token"),
            ("DISCORD_GUILD_ID", "100"),
            ("DISCORD_BOT_CHANNEL_ID", "110"),
            ("DISCORD_LEAGUE_OFFICE_CHANNEL_ID", "120"),
            ("DISCORD_LEAGUE_ADMIN_ROLE_ID", "130"),
            ("DATABASE_PATH", "data/league.sqlite3"),
        ];
        for (key, invalid) in [
            ("DISCORD_TOKEN", " "),
            ("DISCORD_GUILD_ID", "0"),
            ("DISCORD_BOT_CHANNEL_ID", "not-a-snowflake"),
            ("DISCORD_LEAGUE_OFFICE_CHANNEL_ID", "110"),
            ("DISCORD_LEAGUE_ADMIN_ROLE_ID", "-1"),
            ("DATABASE_PATH", ""),
            ("DATABASE_PATH", ":memory:"),
            ("DATABASE_PATH", "file::memory:"),
        ] {
            let result = Config::read(|requested| {
                if requested == key {
                    Some(invalid.into())
                } else {
                    valid
                        .iter()
                        .find(|(name, _)| *name == requested)
                        .map(|(_, value)| (*value).into())
                }
            });
            assert!(result.is_err(), "accepted invalid {key}");
        }
        assert!(Config::read(|_| None).is_err());
        let config = Config::read(|requested| {
            valid
                .iter()
                .find(|(name, _)| *name == requested)
                .map(|(_, value)| (*value).into())
        })?;
        assert_eq!(config.ids.guild_id.get(), 100);
        assert_eq!(config.ids.office_channel_id.get(), 120);
        assert_eq!(
            config.database_path,
            std::path::Path::new("data/league.sqlite3")
        );
        Ok(())
    }
}
