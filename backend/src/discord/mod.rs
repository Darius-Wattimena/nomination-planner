//! Sending messages to Discord and answering slash commands, without a gateway connection. See `README.md` here.
//!
//! - [`client`]: the planner's messages to the channels that follow it, queued and posted with Discord's REST API.
//! - [`interactions`]: the endpoint Discord calls for each slash command, checked with the application's public key.
//! - [`planner`]: the slash commands and the channels to send to, on the store of the `discord` collection.
//! - [`commands`]: registering the slash commands with Discord.
//! - [`embed`]: the embeds, as Discord's API takes them.
//! - [`emojis`]: the gamemode icons, application emojis looked up when starting and uploaded when registering.
//! - [`presence`]: a gateway connection that only shows the bot as online.

pub mod client;
pub mod commands;
pub mod embed;
pub mod emojis;
pub mod interactions;
pub mod planner;
pub mod presence;
pub mod rest;

pub use client::{DiscordClient, DiscordListeners, Listener, NoDiscord, RestDiscordClient};
pub use embed::{Embed, EmbedColor, EmbedFooter, EmbedThumbnail};
pub use emojis::ModeIcons;
pub use interactions::{DiscordCommands, Interactions};
pub use rest::DiscordApi;

/// The osu! game modes, the model's: the names of Kotlin's `Gamemode` in the `discord` documents and command choices.
pub use crate::model::Gamemode;
/// A channel following the planner's messages, a document of the `discord` collection.
pub use crate::store::discord_listeners::DiscordEventListener;
