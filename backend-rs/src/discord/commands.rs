//! Registering the slash commands with Discord, which JDA did for each server when it connected (`onGuildReady`).
//!
//! Without a gateway the planner doesn't hear about servers, so the commands are registered once for the whole
//! application ("global" commands), which every server the bot is in gets, also servers added later. The copies JDA
//! registered in each server are removed at the same time, else every server would show the command twice.
//!
//! Run it with `cargo run --bin register-discord-commands` (see `backend-rs/src/discord/README.md`). Registering again is
//! harmless: Discord replaces the commands with the same ones.

use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Gamemode;
use super::rest::{DiscordApi, DiscordError};

/// Option types of Discord's API
const SUB_COMMAND: u8 = 1;
const STRING: u8 = 3;

/// Context 0: in a server. The commands did nothing elsewhere, so they are only offered there.
const GUILD: u8 = 0;

/// The `/planner` command with its `register` and `remove` subcommands, with the names, descriptions and choices of
/// Kotlin's `DiscordBotHandler.command()`.
pub fn planner_command() -> Value {
    let choices: Vec<Value> = Gamemode::ALL
        .iter()
        .map(|gamemode| json!({ "name": gamemode.readable_name(), "value": gamemode.as_str() }))
        .collect();
    json!({
        "type": 1,
        "name": "planner",
        "description": "All nomination planner slash commands",
        "contexts": [GUILD],
        "default_member_permissions": null,
        "options": [
            {
                "type": SUB_COMMAND,
                "name": "register",
                "description": "Register a listener of bnplanner events",
                "options": [
                    {
                        "type": STRING,
                        "name": "gamemode",
                        "description": "The osu! game mode the event is for",
                        "required": false,
                        "choices": choices,
                    }
                ],
            },
            {
                "type": SUB_COMMAND,
                "name": "remove",
                "description": "Remove a listener of bnplanner events",
            },
        ],
    })
}

/// What registering did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Registered {
    pub application_id: String,
    /// The servers JDA's copies of the commands were removed from
    pub cleared_guilds: Vec<String>,
}

#[derive(Deserialize)]
struct Application {
    id: String,
}

#[derive(Deserialize)]
struct PartialGuild {
    id: String,
}

/// Registers the commands for the whole application and removes the per-server copies JDA made.
pub async fn register_commands(api: &DiscordApi) -> Result<Registered, DiscordError> {
    let application: Application = api.call(Method::GET, "/applications/@me", None).await?;
    let commands = json!([planner_command()]);
    api.call_ignoring_answer(
        Method::PUT,
        &format!("/applications/{}/commands", application.id),
        Some(&commands),
    )
    .await?;
    tracing::info!(
        "Registered the slash commands of application {}",
        application.id
    );

    let mut cleared_guilds = Vec::new();
    for guild in guilds(api).await? {
        let path = format!(
            "/applications/{}/guilds/{}/commands",
            application.id, guild.id
        );
        let existing: Vec<Value> = api.call(Method::GET, &path, None).await?;
        if !existing.is_empty() {
            api.call_ignoring_answer(Method::PUT, &path, Some(&json!([])))
                .await?;
            tracing::info!("Removed the commands JDA registered in server {}", guild.id);
            cleared_guilds.push(guild.id);
        }
    }
    Ok(Registered {
        application_id: application.id,
        cleared_guilds,
    })
}

/// Every server the bot is in, 200 at a time.
async fn guilds(api: &DiscordApi) -> Result<Vec<PartialGuild>, DiscordError> {
    let mut all = Vec::new();
    loop {
        let path = match all.last() {
            Some(PartialGuild { id }) => format!("/users/@me/guilds?limit=200&after={id}"),
            None => "/users/@me/guilds?limit=200".to_string(),
        };
        let page: Vec<PartialGuild> = api.call(Method::GET, &path, None).await?;
        let done = page.len() < 200;
        all.extend(page);
        if done {
            return Ok(all);
        }
    }
}
