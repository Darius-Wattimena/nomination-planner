//! Sending messages to Discord and answering slash commands, without a gateway connection. See `README.md` here.
//!
//! - [`client`]: the planner's messages to the channels that follow it, queued and posted with Discord's REST API.
//! - [`interactions`]: the endpoint Discord calls for each slash command, checked with the application's public key.
//! - [`commands`]: registering the slash commands with Discord.
//! - [`embed`]: the embeds, as Discord's API takes them.

pub mod client;
pub mod commands;
pub mod embed;
pub mod interactions;
pub mod rest;

pub use client::{DiscordClient, DiscordListeners, Listener, NoDiscord, RestDiscordClient};
pub use embed::{Editor, Embed, EmbedColor, EmbedFooter, EmbedThumbnail};
pub use interactions::{DiscordCommands, Interactions};
pub use rest::DiscordApi;

/// The osu! game modes, with the names Kotlin's `Gamemode` has in the `discord` documents and command choices.
///
/// To be replaced by the model's game mode once there is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Gamemode {
    Osu,
    Taiko,
    Fruits,
    Mania,
}

impl Gamemode {
    pub const ALL: [Gamemode; 4] = [
        Gamemode::Osu,
        Gamemode::Taiko,
        Gamemode::Fruits,
        Gamemode::Mania,
    ];

    /// The name of Kotlin's enum, as stored and as the value of the command's choices.
    pub const fn name(self) -> &'static str {
        match self {
            Gamemode::Osu => "osu",
            Gamemode::Taiko => "taiko",
            Gamemode::Fruits => "fruits",
            Gamemode::Mania => "mania",
        }
    }

    /// Like `Gamemode.toReadableName()`: catch instead of fruits.
    pub const fn readable_name(self) -> &'static str {
        match self {
            Gamemode::Fruits => "catch",
            other => other.name(),
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|gamemode| gamemode.name() == name)
    }
}
