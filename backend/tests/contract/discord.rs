//! The Discord messages of each step: what the Rust backend sends, as the JSON posted to Discord, against
//! `tests/contract/discord-messages.json`.
//!
//! Until the messages were reworked this compared them with the messages the Kotlin backend sent (the `discord` of each
//! recorded step). The planner's messages now look different on purpose (see `intended.md`), so the expected ones are
//! recorded from the Rust backend itself: `CONTRACT_RECORD_DISCORD=1 cargo test --test contract` writes the file anew, to
//! look over in the diff before committing it.
//!
//! The gamemode emojis are the made-up `<:mode_osu:1>`, `<:mode_taiko:2>`, `<:mode_catch:3>` and `<:mode_mania:4>`. A Discord
//! timestamp of the last hour, like a beatmap added during the replay, is written `<t:<now>:R>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use bnplanner::discord::{DiscordClient, Embed, Gamemode, ModeIcons};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::compare::Difference;

/// Set to record the messages instead of comparing them
pub const RECORD_VARIABLE: &str = "CONTRACT_RECORD_DISCORD";

/// One message: the embed as posted, whether it was confidential and for which game modes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
        let mut embed = serde_json::to_value(&embed).expect("an embed is JSON");
        if let Some(description) = embed["description"].as_str() {
            embed["description"] = Value::String(recent_as_now(description));
        }
        self.sent.lock().unwrap().push(Sent {
            embed,
            confidential,
            gamemodes: gamemodes.iter().map(|it| it.as_str().to_string()).collect(),
        });
    }

    fn icons(&self) -> ModeIcons {
        ModeIcons::with_ids(["1", "2", "3", "4"])
    }
}

/// A timestamp of the last hour (or the next) becomes `<t:<now>:R>`, as it differs every run
fn recent_as_now(text: &str) -> String {
    static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<t:(-?\d+):R>").unwrap());
    let now = jiff::Timestamp::now().as_second();
    TIMESTAMP
        .replace_all(text, |found: &regex::Captures| {
            let seconds: i64 = found[1].parse().unwrap_or(i64::MIN);
            if seconds.abs_diff(now) <= 3600 {
                "<t:<now>:R>".to_string()
            } else {
                found[0].to_string()
            }
        })
        .into_owned()
}

/// `tests/contract/discord-messages.json`
pub fn expected_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contract/discord-messages.json")
}

/// The expected messages by step, as `passing.txt` names the steps. A step that isn't there sends none.
pub fn read_expected() -> BTreeMap<String, Vec<Sent>> {
    let file = expected_file();
    let text = std::fs::read_to_string(&file)
        .unwrap_or_else(|error| panic!("can't read {}: {error}", file.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("can't read {}: {error}", file.display()))
}

/// Writes the messages the steps sent as the expected ones, leaving out steps without any.
pub fn write_expected(sent: &BTreeMap<String, Vec<Sent>>) {
    let file = expected_file();
    let with_messages: BTreeMap<&String, &Vec<Sent>> =
        sent.iter().filter(|(_, it)| !it.is_empty()).collect();
    let mut text = serde_json::to_string_pretty(&with_messages).expect("messages are JSON");
    text.push('\n');
    std::fs::write(&file, text)
        .unwrap_or_else(|error| panic!("can't write {}: {error}", file.display()));
}

/// Where the messages of a step differ from those expected, message by message.
pub fn compare(expected: &[Sent], actual: &[Sent]) -> Vec<Difference> {
    let mut differences = Vec::new();
    if expected.len() != actual.len() {
        differences.push(Difference::new(
            "discord",
            format!("{} messages: {}", expected.len(), show(expected)),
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
