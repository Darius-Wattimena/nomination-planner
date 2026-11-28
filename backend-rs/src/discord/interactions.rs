//! Slash commands over HTTP: Discord POSTs each use of a command to [`INTERACTIONS_PATH`], signed with the application's
//! key, instead of sending it over a gateway connection kept open as JDA did.
//!
//! Each call is checked against the application's public key (`discord.public-key`) and answered within Discord's 3
//! seconds: with the reply itself when the planner has it in time, else with "thinking…" (a deferred answer) and the reply
//! afterwards through the interaction's webhook, as Kotlin's `deferReply()` and `event.hook` did.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Gamemode;
use super::embed::{AWT_GREEN, AWT_RED, Embed};
use super::rest::DiscordApi;

/// Where Discord sends the interactions: the "Interactions Endpoint URL" of the application is the planner's address
/// followed by this.
pub const INTERACTIONS_PATH: &str = "/v2/discord/interactions";

/// How old (or how far ahead) a signed timestamp may be, against replaying a call that was overheard.
pub const MAX_TIMESTAMP_AGE: Duration = Duration::from_secs(5 * 60);

/// Discord waits 3 seconds for the answer. After this the planner defers and sends the reply later.
pub const DEFER_AFTER: Duration = Duration::from_millis(2000);

/// The ADMINISTRATOR permission bit
const ADMINISTRATOR: u64 = 1 << 3;

/// Message flag: only the user who used the command sees the reply
const EPHEMERAL: u64 = 1 << 6;

/// What the planner does for the slash commands, implemented by the planner's services.
///
/// The checks that belong to Discord (a server, an administrator, a known game mode) are done before these are called.
pub trait DiscordCommands: Send + Sync + 'static {
    /// `/planner register [gamemode]`: this channel follows the planner, for one game mode or all. Registering a channel
    /// again replaces its game mode and keeps it confidential when it was.
    fn register(
        &self,
        channel: Channel,
        gamemode: Option<Gamemode>,
    ) -> impl Future<Output = RegisterOutcome> + Send;

    /// `/planner remove`: this channel stops following the planner.
    fn remove(&self, channel: Channel) -> impl Future<Output = RemoveOutcome> + Send;
}

/// The channel a command was used in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub guild_id: String,
    pub channel_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterOutcome {
    Registered,
    /// Writing to the database failed
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveOutcome {
    Removed,
    NothingRegistered,
    /// Writing to the database failed
    Failed,
}

/// A slash command the planner runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Register {
        channel: Channel,
        gamemode: Option<Gamemode>,
    },
    Remove {
        channel: Channel,
    },
}

/// The message answering a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Embed(Embed),
    Text(String),
    /// Seen only by the user who used the command
    Ephemeral(String),
}

impl Reply {
    /// The message as Discord's API takes it.
    pub fn to_message(&self) -> Value {
        match self {
            Reply::Embed(embed) => json!({ "embeds": [embed] }),
            Reply::Text(text) => json!({ "content": text }),
            Reply::Ephemeral(text) => json!({ "content": text, "flags": EPHEMERAL }),
        }
    }
}

/// What to do with an interaction, before running anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Answer right away, without the planner
    Reply(Reply),
    /// Run the command, which may take longer
    Run(Command),
}

/// An interaction as Discord sends it, with the fields the planner reads.
#[derive(Debug, Clone, Deserialize)]
pub struct Interaction {
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub application_id: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub data: Option<CommandData>,
    #[serde(default)]
    pub guild_id: Option<String>,
    #[serde(default)]
    pub channel_id: Option<String>,
    #[serde(default)]
    pub channel: Option<PartialChannel>,
    /// Only in a server
    #[serde(default)]
    pub member: Option<Member>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PartialChannel {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Member {
    /// The member's permissions in the channel, as a number in text
    #[serde(default)]
    pub permissions: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommandData {
    pub name: String,
    #[serde(default)]
    pub options: Vec<CommandOption>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommandOption {
    pub name: String,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub options: Vec<CommandOption>,
}

mod kinds {
    pub const PING: u8 = 1;
    pub const APPLICATION_COMMAND: u8 = 2;
}

mod responses {
    pub const PONG: u8 = 1;
    pub const CHANNEL_MESSAGE_WITH_SOURCE: u8 = 4;
    pub const DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE: u8 = 5;
}

/// Works out what to do with a slash command, with the checks of Kotlin's `DiscordBotHandler`.
pub fn plan(interaction: &Interaction) -> Plan {
    let Some(data) = interaction
        .data
        .as_ref()
        .filter(|data| data.name == "planner")
    else {
        return Plan::Reply(Reply::Ephemeral("Unknown command".into()));
    };
    // Kotlin ignored commands outside a server; over HTTP every interaction needs an answer
    let (Some(guild_id), Some(member)) = (&interaction.guild_id, &interaction.member) else {
        return Plan::Reply(Reply::Ephemeral(
            "The planner's commands only work in a server".into(),
        ));
    };
    let Some(channel_id) = interaction.channel_id.clone().or_else(|| {
        interaction
            .channel
            .as_ref()
            .map(|channel| channel.id.clone())
    }) else {
        return Plan::Reply(Reply::Ephemeral("Unknown channel".into()));
    };
    let channel = Channel {
        guild_id: guild_id.clone(),
        channel_id,
    };
    tracing::info!("Handling planner discord message. (guildId = {guild_id})");

    let Some(subcommand) = data.options.first() else {
        return Plan::Reply(Reply::Ephemeral("Unknown command".into()));
    };
    let is_admin = member
        .permissions
        .as_deref()
        .and_then(|permissions| permissions.parse::<u64>().ok())
        .is_some_and(|permissions| permissions & ADMINISTRATOR != 0);

    match subcommand.name.as_str() {
        "register" => {
            let gamemode_value = subcommand
                .options
                .iter()
                .find(|option| option.name == "gamemode")
                .and_then(|option| option.value.as_ref())
                .map(|value| match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                });
            let gamemode = gamemode_value
                .as_deref()
                .map(|value| value.to_lowercase().parse::<Gamemode>().ok());
            match gamemode {
                Some(None) => Plan::Reply(Reply::Text(format!(
                    "Unknown game mode `{}`",
                    gamemode_value.unwrap_or_default()
                ))),
                _ if !is_admin => Plan::Reply(not_an_administrator()),
                gamemode => Plan::Run(Command::Register {
                    channel,
                    gamemode: gamemode.flatten(),
                }),
            }
        }
        "remove" if !is_admin => Plan::Reply(not_an_administrator()),
        "remove" => Plan::Run(Command::Remove { channel }),
        _ => Plan::Reply(Reply::Ephemeral("Unknown command".into())),
    }
}

fn not_an_administrator() -> Reply {
    Reply::Embed(Embed::reply(
        "**You need to be an administrator to execute this command**",
        AWT_RED,
    ))
}

/// Runs a command and words the reply as Kotlin's `DiscordBotHandler` did.
pub async fn run<C: DiscordCommands>(commands: &C, command: Command) -> Reply {
    let embed = match command {
        Command::Register { channel, gamemode } => match commands.register(channel, gamemode).await
        {
            RegisterOutcome::Registered => Embed::reply(
                match gamemode {
                    Some(gamemode) => format!(
                        "**Registered listener at channel**\nGame mode: `{}`",
                        gamemode.readable_name()
                    ),
                    None => "**Registered listener at channel**\nGame mode: all modes".into(),
                },
                AWT_GREEN,
            ),
            RegisterOutcome::Failed => Embed::reply(
                "**ERROR: Could not register listener!**\nPlease try again.\nIf this keeps occurring, contact Greaper",
                AWT_RED,
            ),
        },
        Command::Remove { channel } => match commands.remove(channel).await {
            RemoveOutcome::Removed => Embed::reply("**Removed listener**", AWT_GREEN),
            RemoveOutcome::NothingRegistered => Embed::reply(
                "**ERROR: Could not remove listener!**\nNothing is registered for this channel",
                AWT_RED,
            ),
            RemoveOutcome::Failed => Embed::reply(
                "**ERROR: Could not remove listener!**\nPlease try again.\nIf this keeps occurring, contact Greaper",
                AWT_RED,
            ),
        },
    };
    Reply::Embed(embed)
}

/// The application's public key, as the developer portal shows it (64 hexadecimal characters).
pub fn parse_public_key(hex: &str) -> Result<VerifyingKey, String> {
    let bytes: [u8; 32] = decode_hex(hex.trim())
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or("discord.public-key should be 64 hexadecimal characters")?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| "discord.public-key is not a valid key".into())
}

/// Why a call isn't from Discord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureError {
    Missing,
    Malformed,
    Invalid,
    /// The timestamp is too old or too far ahead
    Expired,
}

/// Checks Discord's signature of `timestamp` followed by `body`, and that the timestamp is recent.
pub fn verify_signature(
    key: &VerifyingKey,
    signature: Option<&str>,
    timestamp: Option<&str>,
    body: &[u8],
    now: SystemTime,
) -> Result<(), SignatureError> {
    let (Some(signature), Some(timestamp)) = (signature, timestamp) else {
        return Err(SignatureError::Missing);
    };
    let signature: [u8; 64] = decode_hex(signature)
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(SignatureError::Malformed)?;
    let signed_at = timestamp
        .parse::<u64>()
        .map_err(|_| SignatureError::Malformed)?;

    let mut message = Vec::with_capacity(timestamp.len() + body.len());
    message.extend_from_slice(timestamp.as_bytes());
    message.extend_from_slice(body);
    key.verify(&message, &Signature::from_bytes(&signature))
        .map_err(|_| SignatureError::Invalid)?;

    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if now.abs_diff(signed_at) > MAX_TIMESTAMP_AGE.as_secs() {
        return Err(SignatureError::Expired);
    }
    Ok(())
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok())
        .collect()
}

/// What the interactions endpoint needs.
pub struct Interactions<C> {
    commands: Arc<C>,
    public_key: VerifyingKey,
    api: Arc<DiscordApi>,
    defer_after: Duration,
}

impl<C: DiscordCommands> Interactions<C> {
    /// `api` sends the replies that come after a deferred answer.
    pub fn new(commands: Arc<C>, public_key: VerifyingKey, api: Arc<DiscordApi>) -> Self {
        Self {
            commands,
            public_key,
            api,
            defer_after: DEFER_AFTER,
        }
    }

    /// Defers after another time than [`DEFER_AFTER`], for tests.
    pub fn defer_after(mut self, defer_after: Duration) -> Self {
        self.defer_after = defer_after;
        self
    }
}

/// The endpoint at [`INTERACTIONS_PATH`], to merge into the planner's router.
pub fn router<C: DiscordCommands>(interactions: Interactions<C>) -> Router {
    Router::new()
        .route(INTERACTIONS_PATH, post(handle::<C>))
        .with_state(Arc::new(interactions))
}

async fn handle<C: DiscordCommands>(
    State(state): State<Arc<Interactions<C>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    if let Err(error) = verify_signature(
        &state.public_key,
        header("x-signature-ed25519"),
        header("x-signature-timestamp"),
        &body,
        SystemTime::now(),
    ) {
        tracing::debug!("Refused a Discord interaction: {error:?}");
        return (StatusCode::UNAUTHORIZED, "invalid request signature").into_response();
    }

    let interaction: Interaction = match serde_json::from_slice(&body) {
        Ok(interaction) => interaction,
        Err(error) => {
            tracing::warn!("Can't read a Discord interaction: {error}");
            return StatusCode::BAD_REQUEST.into_response();
        }
    };

    match interaction.kind {
        kinds::PING => Json(json!({ "type": responses::PONG })).into_response(),
        kinds::APPLICATION_COMMAND => match plan(&interaction) {
            Plan::Reply(reply) => answer(&reply),
            Plan::Run(command) => run_in_time(&state, &interaction, command).await,
        },
        kind => {
            tracing::warn!(
                "Discord sent an interaction of type {kind}, which the planner doesn't use"
            );
            answer(&Reply::Ephemeral("Unknown interaction".into()))
        }
    }
}

fn answer(reply: &Reply) -> Response {
    Json(json!({
        "type": responses::CHANNEL_MESSAGE_WITH_SOURCE,
        "data": reply.to_message(),
    }))
    .into_response()
}

/// Answers with the reply when the command is done in time, else defers and sends the reply when it is done.
async fn run_in_time<C: DiscordCommands>(
    state: &Interactions<C>,
    interaction: &Interaction,
    command: Command,
) -> Response {
    let commands = state.commands.clone();
    let mut running = tokio::spawn(async move { run(commands.as_ref(), command).await });

    match tokio::time::timeout(state.defer_after, &mut running).await {
        Ok(reply) => answer(&reply.unwrap_or_else(|error| failed(&error))),
        Err(_) => {
            let api = state.api.clone();
            let path = format!(
                "/webhooks/{}/{}/messages/@original",
                interaction.application_id, interaction.token
            );
            tokio::spawn(async move {
                let reply = running.await.unwrap_or_else(|error| failed(&error));
                if let Err(error) = api
                    .call_ignoring_answer(Method::PATCH, &path, Some(&reply.to_message()))
                    .await
                {
                    tracing::error!("Could not send the reply to a Discord command: {error}");
                }
            });
            Json(json!({ "type": responses::DEFERRED_CHANNEL_MESSAGE_WITH_SOURCE })).into_response()
        }
    }
}

fn failed(error: &tokio::task::JoinError) -> Reply {
    tracing::error!("A Discord command failed: {error}");
    Reply::Embed(Embed::reply(
        "**ERROR: Something went wrong!**\nPlease try again.\nIf this keeps occurring, contact Greaper",
        AWT_RED,
    ))
}
