//! The gamemode icons of the messages: application emojis of the bot named `mode_osu`, `mode_taiko`, `mode_catch` and
//! `mode_mania` (the PNGs of `discord-emojis/`, made by `cargo run --example emojis`).
//!
//! Each bot application has emojis of its own, with ids of its own, so the planner looks them up by name when it starts
//! ([`lookup`]). `register-discord-commands` uploads the ones a bot doesn't have yet ([`upload_missing`]). Without them the
//! messages name the gamemodes in text, like `osu!taiko`.

use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use super::Gamemode;
use super::rest::{DiscordApi, DiscordError};

/// How long starting up waits for Discord at most, before going on without the emojis.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(15);

/// The PNG of each gamemode's emoji, in the order of [`Gamemode::ALL`].
pub const EMOJI_IMAGES: [(Gamemode, &[u8]); 4] = [
    (
        Gamemode::Osu,
        include_bytes!("../../../discord-emojis/mode_osu.png"),
    ),
    (
        Gamemode::Taiko,
        include_bytes!("../../../discord-emojis/mode_taiko.png"),
    ),
    (
        Gamemode::Fruits,
        include_bytes!("../../../discord-emojis/mode_catch.png"),
    ),
    (
        Gamemode::Mania,
        include_bytes!("../../../discord-emojis/mode_mania.png"),
    ),
];

/// The name of a gamemode's application emoji
pub const fn emoji_name(gamemode: Gamemode) -> &'static str {
    match gamemode {
        Gamemode::Osu => "mode_osu",
        Gamemode::Taiko => "mode_taiko",
        Gamemode::Fruits => "mode_catch",
        Gamemode::Mania => "mode_mania",
    }
}

const fn index(gamemode: Gamemode) -> usize {
    match gamemode {
        Gamemode::Osu => 0,
        Gamemode::Taiko => 1,
        Gamemode::Fruits => 2,
        Gamemode::Mania => 3,
    }
}

/// How the messages show each gamemode: its emoji like `<:mode_taiko:123>`, or its name like `osu!taiko` when the bot has
/// no emoji for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModeIcons {
    emojis: [Option<String>; 4],
}

/// An emoji of the application, as Discord lists them
#[derive(Debug, Clone, Deserialize)]
pub struct Emoji {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub animated: bool,
}

impl ModeIcons {
    /// The gamemodes by name, without emojis
    pub fn text() -> Self {
        Self::default()
    }

    /// The emojis of these ids, for tests and the contract replay
    pub fn with_ids(ids: [&str; 4]) -> Self {
        let mut icons = Self::default();
        for (gamemode, id) in Gamemode::ALL.iter().zip(ids) {
            icons.emojis[index(*gamemode)] = Some(format!("<:{}:{id}>", emoji_name(*gamemode)));
        }
        icons
    }

    /// The gamemode emojis among the application's, by name
    pub fn from_emojis(emojis: &[Emoji]) -> Self {
        let mut icons = Self::default();
        for gamemode in Gamemode::ALL.iter().copied() {
            let name = emoji_name(gamemode);
            if let Some(emoji) = emojis.iter().find(|it| it.name == name) {
                let prefix = if emoji.animated { "a" } else { "" };
                icons.emojis[index(gamemode)] = Some(format!("<{prefix}:{name}:{}>", emoji.id));
            }
        }
        icons
    }

    /// The gamemodes without an emoji
    pub fn missing(&self) -> Vec<Gamemode> {
        Gamemode::ALL
            .iter()
            .copied()
            .filter(|it| self.emojis[index(*it)].is_none())
            .collect()
    }

    /// The emoji of a gamemode, or its name
    pub fn icon(&self, gamemode: Gamemode) -> &str {
        self.emojis[index(gamemode)]
            .as_deref()
            .unwrap_or(gamemode.osu_name())
    }

    /// The gamemodes at the end of a line: emojis side by side, or their names in brackets when the bot lacks one, like
    /// `(osu!, osu!catch)`. Empty without gamemodes.
    pub fn tag(&self, gamemodes: impl IntoIterator<Item = Gamemode>) -> String {
        let gamemodes: Vec<Gamemode> = gamemodes.into_iter().collect();
        if gamemodes.is_empty() {
            String::new()
        } else if gamemodes.iter().all(|it| self.emojis[index(*it)].is_some()) {
            self.list(gamemodes)
        } else {
            let names: Vec<&str> = gamemodes.iter().map(|it| it.osu_name()).collect();
            format!("({})", names.join(", "))
        }
    }

    /// Several gamemodes: emojis side by side, names separated by commas
    pub fn list(&self, gamemodes: impl IntoIterator<Item = Gamemode>) -> String {
        let gamemodes: Vec<Gamemode> = gamemodes.into_iter().collect();
        let all_emojis = gamemodes.iter().all(|it| self.emojis[index(*it)].is_some());
        let icons: Vec<&str> = gamemodes.iter().map(|it| self.icon(*it)).collect();
        icons.join(if all_emojis { " " } else { ", " })
    }
}

#[derive(Deserialize)]
struct Application {
    id: String,
}

#[derive(Deserialize)]
struct EmojiList {
    #[serde(default)]
    items: Vec<Emoji>,
}

/// The id of the bot's application
pub async fn application_id(api: &DiscordApi) -> Result<String, DiscordError> {
    let application: Application = api.call(Method::GET, "/applications/@me", None).await?;
    Ok(application.id)
}

/// The emojis of an application
pub async fn application_emojis(
    api: &DiscordApi,
    application_id: &str,
) -> Result<Vec<Emoji>, DiscordError> {
    let list: EmojiList = api
        .call(
            Method::GET,
            &format!("/applications/{application_id}/emojis"),
            None,
        )
        .await?;
    Ok(list.items)
}

/// The gamemode emojis of the bot, looked up once when starting. Never fails: without them, or when Discord can't be asked,
/// the gamemodes are named in text and the log says so once.
pub async fn lookup(api: &DiscordApi) -> ModeIcons {
    let found = tokio::time::timeout(LOOKUP_TIMEOUT, async {
        let id = application_id(api).await?;
        application_emojis(api, &id).await
    })
    .await;
    let emojis = match found {
        Ok(Ok(emojis)) => emojis,
        Ok(Err(error)) => {
            tracing::warn!(
                "Could not look up the gamemode emojis, the messages name the gamemodes instead: {error}"
            );
            return ModeIcons::text();
        }
        Err(_) => {
            tracing::warn!(
                "Discord took too long to list the gamemode emojis, the messages name the gamemodes instead"
            );
            return ModeIcons::text();
        }
    };
    let icons = ModeIcons::from_emojis(&emojis);
    let missing = icons.missing();
    if missing.is_empty() {
        tracing::info!("Found the gamemode emojis of the bot");
    } else {
        let names: Vec<&str> = missing.iter().map(|it| emoji_name(*it)).collect();
        tracing::warn!(
            "The bot has no emoji {}, the messages name those gamemodes instead. register-discord-commands uploads them",
            names.join(", ")
        );
    }
    icons
}

/// Uploads the gamemode emojis the application doesn't have yet, leaving the ones it has as they are. Returns the names of
/// the uploaded ones.
pub async fn upload_missing(
    api: &DiscordApi,
    application_id: &str,
) -> Result<Vec<&'static str>, DiscordError> {
    let existing = application_emojis(api, application_id).await?;
    let mut uploaded = Vec::new();
    for (gamemode, png) in EMOJI_IMAGES {
        let name = emoji_name(gamemode);
        if existing.iter().any(|it| it.name == name) {
            continue;
        }
        let body = json!({
            "name": name,
            "image": format!("data:image/png;base64,{}", base64(png)),
        });
        api.call_ignoring_answer(
            Method::POST,
            &format!("/applications/{application_id}/emojis"),
            Some(&body),
        )
        .await?;
        tracing::info!("Uploaded the emoji {name} to application {application_id}");
        uploaded.push(name);
    }
    Ok(uploaded)
}

/// Standard base64 with padding, for the data URI Discord takes an emoji's image as
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        let digits = [18, 12, 6, 0].map(|shift| ALPHABET[(n >> shift) as usize & 63] as char);
        text.push(digits[0]);
        text.push(digits[1]);
        text.push(if chunk.len() > 1 { digits[2] } else { '=' });
        text.push(if chunk.len() > 2 { digits[3] } else { '=' });
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_pads_like_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn the_images_are_pngs() {
        for (_, png) in EMOJI_IMAGES {
            assert_eq!(&png[1..4], b"PNG");
        }
    }

    #[test]
    fn missing_emojis_are_named_in_text() {
        let icons = ModeIcons::from_emojis(&[Emoji {
            id: "7".into(),
            name: "mode_taiko".into(),
            animated: false,
        }]);
        assert_eq!(icons.icon(Gamemode::Taiko), "<:mode_taiko:7>");
        assert_eq!(icons.icon(Gamemode::Fruits), "osu!catch");
        assert_eq!(
            icons.missing(),
            [Gamemode::Osu, Gamemode::Fruits, Gamemode::Mania]
        );
        assert_eq!(
            icons.list([Gamemode::Taiko, Gamemode::Osu]),
            "<:mode_taiko:7>, osu!"
        );
        assert_eq!(
            icons.tag([Gamemode::Taiko, Gamemode::Osu]),
            "(osu!taiko, osu!)"
        );
        assert_eq!(icons.tag([]), "");
        assert_eq!(
            ModeIcons::with_ids(["1", "2", "3", "4"]).tag([Gamemode::Osu, Gamemode::Mania]),
            "<:mode_osu:1> <:mode_mania:4>"
        );
        assert_eq!(
            ModeIcons::with_ids(["1", "2", "3", "4"]).list([Gamemode::Osu, Gamemode::Mania]),
            "<:mode_osu:1> <:mode_mania:4>"
        );
    }
}
