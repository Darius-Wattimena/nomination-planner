//! The embeds the planner posts, written as Discord's REST API expects them, the same JSON JDA's `MessageEmbed.toData()` sent.

use serde::Serialize;

/// Discord refuses a longer description (`MessageEmbed.DESCRIPTION_MAX_LENGTH`).
pub const DESCRIPTION_MAX_LENGTH: usize = 4096;

/// A message of the planner: the description with a coloured bar, a thumbnail on the right and a footer, like Kotlin's
/// `EmbedMessage`.
///
/// Fields are left out when empty, as JDA does. JDA writes them in another order, which JSON doesn't care about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Embed {
    pub description: String,
    pub color: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<EmbedThumbnail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer: Option<EmbedFooter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmbedThumbnail {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmbedFooter {
    /// Kept when empty, as JDA's `setFooter("", null)` sends `{"text":""}`
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}

impl EmbedThumbnail {
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into() }
    }

    /// The cover of a beatmap set, as `DiscordBotClient.sendBeatmapUpdate` shows it.
    pub fn beatmap(beatmap_id: u32) -> Self {
        Self::new(format!("https://b.ppy.sh/thumb/{beatmap_id}l.jpg"))
    }
}

impl EmbedFooter {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            icon_url: None,
        }
    }

    pub fn with_icon(text: impl Into<String>, icon_url: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            icon_url: Some(icon_url.into()),
        }
    }

    /// The user who made the change, with their osu! avatar, or an empty footer when the planner made it itself.
    pub fn editor(editor: Option<Editor<'_>>) -> Self {
        match editor {
            Some(editor) => Self::with_icon(
                editor.username,
                format!("https://a.ppy.sh/{}", editor.osu_id),
            ),
            None => Self::new(""),
        }
    }
}

/// Who changed a beatmap, for the footer of its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Editor<'a> {
    pub username: &'a str,
    pub osu_id: u32,
}

impl Embed {
    /// What Kotlin's `DiscordBotClient.toEmbed` built: the description cut off at Discord's limit, and no thumbnail when its
    /// url is empty.
    pub fn new(
        description: &str,
        color: EmbedColor,
        thumbnail: EmbedThumbnail,
        footer: EmbedFooter,
    ) -> Self {
        Self {
            description: cut_off(description, DESCRIPTION_MAX_LENGTH),
            color: color.value(),
            thumbnail: (!thumbnail.url.is_empty()).then_some(thumbnail),
            footer: Some(footer),
        }
    }

    /// A reply to a slash command, with a description and colour only, like the `EmbedBuilder`s of `DiscordConfig`.
    pub fn reply(description: impl Into<String>, color: u32) -> Self {
        Self {
            description: description.into(),
            color,
            thumbnail: None,
            footer: None,
        }
    }
}

/// `java.awt.Color.RED` and `GREEN`, which the slash command replies use, not the `EmbedColor`s of the same name.
pub const AWT_RED: u32 = 0xFF0000;
pub const AWT_GREEN: u32 = 0x00FF00;

/// Cuts `text` off at `max` characters, ending in "…", like Kotlin's `cutOff`. Characters are counted in UTF-16 like the
/// `String.length` of Kotlin and Discord's own limit, without splitting a character that takes two.
pub fn cut_off(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_string();
    }
    let mut length = 0;
    let mut end = 0;
    for (index, character) in text.char_indices() {
        if length + character.len_utf16() > max - 1 {
            break;
        }
        length += character.len_utf16();
        end = index + character.len_utf8();
    }
    format!("{}…", &text[..end])
}

/// The colours of Kotlin's `EmbedColor`, with the same values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmbedColor {
    Aqua,
    Green,
    Blue,
    Purple,
    Gold,
    Orange,
    Red,
    Grey,
    DarkerGrey,
    Navy,
    DarkAqua,
    DarkGreen,
    DarkBlue,
    DarkPurple,
    DarkGold,
    DarkOrange,
    DarkRed,
    DarkGrey,
    LightGrey,
    DarkNavy,
    LuminousVividPink,
    DarkVividPink,
}

impl EmbedColor {
    pub const fn value(self) -> u32 {
        match self {
            EmbedColor::Aqua => 1752220,
            EmbedColor::Green => 3066993,
            EmbedColor::Blue => 3447003,
            EmbedColor::Purple => 10181046,
            EmbedColor::Gold => 15844367,
            EmbedColor::Orange => 15105570,
            EmbedColor::Red => 15158332,
            EmbedColor::Grey => 9807270,
            EmbedColor::DarkerGrey => 8359053,
            EmbedColor::Navy => 3426654,
            EmbedColor::DarkAqua => 1146986,
            EmbedColor::DarkGreen => 2067276,
            EmbedColor::DarkBlue => 2123412,
            EmbedColor::DarkPurple => 7419530,
            EmbedColor::DarkGold => 12745742,
            EmbedColor::DarkOrange => 11027200,
            EmbedColor::DarkRed => 10038562,
            EmbedColor::DarkGrey => 9936031,
            EmbedColor::LightGrey => 12370112,
            EmbedColor::DarkNavy => 2899536,
            EmbedColor::LuminousVividPink => 16580705,
            EmbedColor::DarkVividPink => 12320855,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_kept() {
        assert_eq!(cut_off("abc", 3), "abc");
    }

    #[test]
    fn long_text_ends_in_an_ellipsis_within_the_limit() {
        assert_eq!(cut_off("abcdef", 4), "abc…");
        assert_eq!(
            cut_off(&"a".repeat(5000), 4096).encode_utf16().count(),
            4096
        );
    }

    #[test]
    fn a_character_of_two_utf16_units_is_not_split() {
        // "😀" is two UTF-16 units: "a😀b" is 4 long, cut to 3 leaves room for "a" and the ellipsis only
        assert_eq!(cut_off("a😀b", 3), "a…");
        assert_eq!(cut_off("a😀bc", 4), "a😀…");
    }
}
