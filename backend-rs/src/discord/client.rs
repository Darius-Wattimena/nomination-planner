//! Posting the planner's messages to the channels that follow it, like Kotlin's `DiscordBotClient`.
//!
//! Sending never waits on Discord: each message goes into a queue and a background task posts it to every channel that
//! should get it, one call at a time, waiting for Discord's rate limit. Failures are logged and the message is dropped.

use std::future::Future;
use std::sync::Arc;

use reqwest::Method;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::Gamemode;
use super::embed::{Editor, Embed, EmbedColor, EmbedFooter, EmbedThumbnail};
use super::rest::{DiscordApi, codes};

/// How many messages wait at most. More are dropped with an error in the log rather than taking memory while Discord is
/// down; normally there are a few at a time.
const QUEUE_SIZE: usize = 1000;

/// Sends the planner's messages to Discord. [`NoDiscord`] when Discord is turned off, as Kotlin's `discordClient` was
/// `null` then.
pub trait DiscordClient: Send + Sync {
    /// Sends `embed` to each channel that follows these game modes, or only to the confidential channels.
    fn send_embed(&self, embed: Embed, confidential: bool, gamemodes: &[Gamemode]);

    /// A change of a beatmap: its cover as the thumbnail and who changed it in the footer.
    fn send_beatmap_update(
        &self,
        description: &str,
        color: EmbedColor,
        beatmap_id: u32,
        editor: Option<Editor<'_>>,
        confidential: bool,
        gamemodes: &[Gamemode],
    ) {
        self.send(
            description,
            color,
            EmbedThumbnail::beatmap(beatmap_id),
            EmbedFooter::editor(editor),
            confidential,
            gamemodes,
        );
    }

    /// Any message. An empty thumbnail url leaves the thumbnail out.
    fn send(
        &self,
        description: &str,
        color: EmbedColor,
        thumbnail: EmbedThumbnail,
        footer: EmbedFooter,
        confidential: bool,
        gamemodes: &[Gamemode],
    ) {
        self.send_embed(
            Embed::new(description, color, thumbnail, footer),
            confidential,
            gamemodes,
        );
    }
}

/// Discord turned off: sends nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoDiscord;

impl DiscordClient for NoDiscord {
    fn send_embed(&self, _embed: Embed, _confidential: bool, _gamemodes: &[Gamemode]) {}
}

/// A channel following the planner's messages, a document of the `discord` collection (Kotlin's `DiscordEventListener`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub guild_id: String,
    pub channel_id: String,
    /// Only messages of this game mode, or all when `None`
    pub gamemode: Option<Gamemode>,
    /// Gets the confidential messages (errors and such) and nothing else. Only the developer's test server.
    pub confidential: bool,
}

impl Listener {
    /// Whether this channel gets a message, exactly as `DiscordBotClient.send` decided it.
    pub fn receives(&self, confidential: bool, gamemodes: &[Gamemode]) -> bool {
        let is_correct_gamemode = self
            .gamemode
            .is_some_and(|gamemode| gamemodes.contains(&gamemode));
        let is_public_message =
            (gamemodes.is_empty() || self.gamemode.is_none() || is_correct_gamemode)
                && !confidential;
        (confidential && self.confidential) || (!self.confidential && is_public_message)
    }
}

/// Where the sender finds the channels, implemented by the store of the `discord` collection.
pub trait DiscordListeners: Send + Sync + 'static {
    fn listeners(&self) -> impl Future<Output = Vec<Listener>> + Send;

    /// Forgets a channel Discord says was deleted.
    fn remove(&self, listener: &Listener) -> impl Future<Output = ()> + Send;
}

struct Outgoing {
    embed: Embed,
    confidential: bool,
    gamemodes: Vec<Gamemode>,
}

/// Sends through Discord's REST API with the bot token, from a background task.
pub struct RestDiscordClient {
    queue: mpsc::Sender<Outgoing>,
    worker: JoinHandle<()>,
}

impl RestDiscordClient {
    /// Starts the background task posting the messages. Needs a tokio runtime.
    pub fn start<L: DiscordListeners>(api: Arc<DiscordApi>, listeners: L) -> Self {
        let (queue, mut receiver) = mpsc::channel::<Outgoing>(QUEUE_SIZE);
        let worker = tokio::spawn(async move {
            while let Some(message) = receiver.recv().await {
                deliver_to_listeners(&api, &listeners, &message).await;
            }
        });
        Self { queue, worker }
    }

    /// Posts what is still queued and stops, for shutting down without losing messages.
    pub async fn shutdown(self) {
        drop(self.queue);
        if let Err(error) = self.worker.await {
            tracing::error!("The Discord sender stopped unexpectedly: {error}");
        }
    }
}

impl DiscordClient for RestDiscordClient {
    fn send_embed(&self, embed: Embed, confidential: bool, gamemodes: &[Gamemode]) {
        let message = Outgoing {
            embed,
            confidential,
            gamemodes: gamemodes.to_vec(),
        };
        if let Err(error) = self.queue.try_send(message) {
            tracing::error!("Could not queue a Discord message, dropping it: {error}");
        }
    }
}

async fn deliver_to_listeners<L: DiscordListeners>(
    api: &DiscordApi,
    listeners: &L,
    message: &Outgoing,
) {
    let body = json!({ "embeds": [message.embed] });
    for listener in listeners.listeners().await {
        if !listener.receives(message.confidential, &message.gamemodes) {
            continue;
        }
        let path = format!("/channels/{}/messages", listener.channel_id);
        match api
            .call_ignoring_answer(Method::POST, &path, Some(&body))
            .await
        {
            Ok(()) => {}
            Err(error) if error.code() == Some(codes::UNKNOWN_CHANNEL) => {
                // Discord knows the channel is gone, unlike when the bot can't reach the server for a while
                tracing::info!(
                    "Removing the listener of channel {}, it no longer exists (guildId = {})",
                    listener.channel_id,
                    listener.guild_id
                );
                listeners.remove(&listener).await;
            }
            Err(error) if error.code() == Some(codes::MISSING_ACCESS) => {
                tracing::warn!(
                    "Skipping channel {}, the bot can't reach it (guildId = {}): {error}",
                    listener.channel_id,
                    listener.guild_id
                );
            }
            Err(error) => {
                tracing::error!(
                    "Could not deliver discord message to channel {} (guildId = {}): {error}",
                    listener.channel_id,
                    listener.guild_id
                );
            }
        }
    }
}
