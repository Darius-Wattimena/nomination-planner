//! The Discord messages of each step: what the Kotlin backend sent (the `discord` of a recorded step, from its
//! `RecordingDiscord`) against what the Rust backend sends, both as the JSON posted to Discord.
//!
//! A recorded `sendBeatmapUpdate` (with `beatmapId` and `editor`) becomes the embed `DiscordBotClient.sendBeatmapUpdate`
//! built: the beatmap's cover as thumbnail, the editor and their avatar in the footer. A recorded `send` keeps its thumbnail
//! and footer. Fields are left out as JDA's `MessageEmbed.toData()` does: no thumbnail with an empty url, no `icon_url`
//! without one.

use std::sync::Mutex;

use bnplanner::discord::{DiscordClient, Embed, Gamemode};
use serde_json::{Value, json};

use super::compare::Difference;

/// One message: the embed as posted, whether it was confidential and for which game modes.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub embed: Value,
    pub confidential: bool,
    pub gamemodes: Vec<String>,
}

/// Takes Discord's place in the Rust backend, like Kotlin's `RecordingDiscord`.
#[derive(Default)]
pub struct RecordingDiscord {
    sent: Mutex<Vec<Sent>>,
}

impl RecordingDiscord {
    /// What was sent since the last time, in order.
    pub fn take(&self) -> Vec<Sent> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }
}

impl DiscordClient for RecordingDiscord {
    fn send_embed(&self, embed: Embed, confidential: bool, gamemodes: &[Gamemode]) {
        self.sent.lock().unwrap().push(Sent {
            embed: serde_json::to_value(&embed).expect("an embed is JSON"),
            confidential,
            gamemodes: gamemodes.iter().map(|it| it.as_str().to_string()).collect(),
        });
    }
}

/// The values of Kotlin's `EmbedColor`, by name.
fn color(name: &str) -> Option<u32> {
    Some(match name {
        "AQUA" => 1752220,
        "GREEN" => 3066993,
        "BLUE" => 3447003,
        "PURPLE" => 10181046,
        "GOLD" => 15844367,
        "ORANGE" => 15105570,
        "RED" => 15158332,
        "GREY" => 9807270,
        "DARKER_GREY" => 8359053,
        "NAVY" => 3426654,
        "DARK_AQUA" => 1146986,
        "DARK_GREEN" => 2067276,
        "DARK_BLUE" => 2123412,
        "DARK_PURPLE" => 7419530,
        "DARK_GOLD" => 12745742,
        "DARK_ORANGE" => 11027200,
        "DARK_RED" => 10038562,
        "DARK_GREY" => 9936031,
        "LIGHT_GREY" => 12370112,
        "DARK_NAVY" => 2899536,
        "LUMINOUS_VIVID_PINK" => 16580705,
        "DARK_VIVID_PINK" => 12320855,
        _ => return None,
    })
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// A recorded message as the JSON JDA posted for it.
pub fn expected(recorded: &Value) -> Sent {
    let description = text(&recorded["description"]).unwrap_or_default();
    let color_name = text(&recorded["color"]).unwrap_or_default();
    let mut embed = json!({
        "description": description,
        "color": color(color_name).map_or_else(|| json!(color_name), |value| json!(value)),
    });
    if let Some(beatmap_id) = text(&recorded["beatmapId"]) {
        embed["thumbnail"] = json!({ "url": format!("https://b.ppy.sh/thumb/{beatmap_id}l.jpg") });
        embed["footer"] = match recorded["editor"].as_object() {
            Some(editor) => json!({
                "text": editor["username"],
                "icon_url": format!("https://a.ppy.sh/{}", text(&editor["osuId"]).unwrap_or_default()),
            }),
            None => json!({ "text": "" }),
        };
    } else {
        if let Some(url) = text(&recorded["thumbnail"]["url"]).filter(|url| !url.is_empty()) {
            embed["thumbnail"] = json!({ "url": url });
        }
        let mut footer = json!({ "text": text(&recorded["footer"]["text"]).unwrap_or_default() });
        if let Some(icon) = text(&recorded["footer"]["icon_url"]) {
            footer["icon_url"] = json!(icon);
        }
        embed["footer"] = footer;
    }
    Sent {
        embed,
        confidential: recorded["confidential"].as_bool().unwrap_or_default(),
        gamemodes: recorded["gamemodes"]
            .as_array()
            .map(|modes| {
                modes
                    .iter()
                    .filter_map(|it| it.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// Where the messages of a step differ from those recorded, message by message.
pub fn compare(recorded: &[Value], actual: &[Sent]) -> Vec<Difference> {
    let expected: Vec<Sent> = recorded.iter().map(expected).collect();
    let mut differences = Vec::new();
    if expected.len() != actual.len() {
        differences.push(Difference::new(
            "discord",
            format!("{} messages: {}", expected.len(), show(&expected)),
            format!("{} messages: {}", actual.len(), show(actual)),
        ));
        return differences;
    }
    for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
        if expected != actual {
            differences.push(Difference::new(
                format!("discord[{index}]"),
                show(std::slice::from_ref(expected)),
                show(std::slice::from_ref(actual)),
            ));
        }
    }
    differences
}

fn show(messages: &[Sent]) -> String {
    messages
        .iter()
        .map(|it| {
            format!(
                "{} (confidential: {}, gamemodes: {:?})",
                it.embed, it.confidential, it.gamemodes
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}
