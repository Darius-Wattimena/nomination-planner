//! The planner's side of Discord: the slash commands and the channels to send to, both on the store of the `discord`
//! collection, as Kotlin's `DiscordBotHandler` and `DiscordBotClient` used `DiscordEventListenerDataSource`.

use super::interactions::{Channel, DiscordCommands, RegisterOutcome, RemoveOutcome};
use super::{DiscordEventListener, DiscordListeners, Gamemode};
use crate::store::discord_listeners::DiscordListenerStore;

impl DiscordListeners for DiscordListenerStore {
    async fn listeners(&self) -> Vec<DiscordEventListener> {
        DiscordListenerStore::listeners(self)
    }

    async fn remove(&self, listener: &DiscordEventListener) {
        if let Err(error) = DiscordListenerStore::remove(self, listener).await {
            tracing::error!(
                "Could not remove the listener of channel {} (guildId = {}): {error}",
                listener.channel_id,
                listener.guild_id
            );
        }
    }
}

impl DiscordCommands for DiscordListenerStore {
    /// Like `handleListenerRegister`: a new listener, or the one of this channel replaced, keeping it confidential.
    async fn register(&self, channel: Channel, gamemode: Option<Gamemode>) -> RegisterOutcome {
        let existing = self.find_by_guild_id_and_channel_id(&channel.guild_id, &channel.channel_id);
        let new = DiscordEventListener {
            guild_id: channel.guild_id,
            channel_id: channel.channel_id,
            gamemode,
            // Only the developer can make a channel confidential, registering it again keeps that
            confidential: existing.as_ref().is_some_and(|it| it.confidential),
        };
        let success = match existing {
            // Listener doesn't exist yet, create a new one
            None => self.create(new).await.map_err(|error| error.to_string()),
            // Listener is already known for this channel, update it with the new configuration
            Some(old) => match self.replace(&old, new).await {
                Ok(result) if result.matched == 1 => Ok(()),
                Ok(_) => Err("the listener is no longer in the database".to_string()),
                Err(error) => Err(error.to_string()),
            },
        };
        match success {
            Ok(()) => RegisterOutcome::Registered,
            Err(error) => {
                tracing::error!("Could not register a Discord listener: {error}");
                RegisterOutcome::Failed
            }
        }
    }

    /// Like `handleListenerRemove`.
    async fn remove(&self, channel: Channel) -> RemoveOutcome {
        let Some(existing) =
            self.find_by_guild_id_and_channel_id(&channel.guild_id, &channel.channel_id)
        else {
            return RemoveOutcome::NothingRegistered;
        };
        match DiscordListenerStore::remove(self, &existing).await {
            Ok(1) => RemoveOutcome::Removed,
            Ok(_) => {
                tracing::error!(
                    "Could not remove a Discord listener: it is no longer in the database"
                );
                RemoveOutcome::Failed
            }
            Err(error) => {
                tracing::error!("Could not remove a Discord listener: {error}");
                RemoveOutcome::Failed
            }
        }
    }
}
