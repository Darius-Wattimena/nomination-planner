//! The embeds the planner posts, written as Discord's REST API expects them.
//!
//! Every message about a beatmap has the same layout, all in the description: a line for each change, ending with the icon
//! of the gamemode it applies to, then the beatmap as a bold link and `Mapped by <mapper> <its gamemode icons>`. The beatmap's
//! cover is the thumbnail, and who did it is in the footer with their osu! avatar.

use serde::Serialize;

/// Discord refuses a longer description.
pub const DESCRIPTION_MAX_LENGTH: usize = 4096;
/// Discord refuses a longer title.
pub const TITLE_MAX_LENGTH: usize = 256;
/// Discord refuses a longer footer.
pub const FOOTER_MAX_LENGTH: usize = 2048;

/// A message of the planner. Fields are left out when empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Embed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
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

/// Who did what a message tells, at its bottom
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmbedFooter {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}

impl EmbedThumbnail {
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into() }
    }

    /// The cover of a beatmap set
    pub fn beatmap(beatmap_id: impl std::fmt::Display) -> Self {
        Self::new(format!("https://b.ppy.sh/thumb/{beatmap_id}l.jpg"))
    }

    /// Someone's osu! avatar
    pub fn avatar(osu_id: impl std::fmt::Display) -> Self {
        Self::new(format!("https://a.ppy.sh/{osu_id}"))
    }
}

impl EmbedFooter {
    pub fn new(text: &str) -> Self {
        Self {
            text: cut_off(text, FOOTER_MAX_LENGTH),
            icon_url: None,
        }
    }

    /// Someone on osu!, with their avatar
    pub fn user(username: &str, osu_id: impl std::fmt::Display) -> Self {
        Self {
            icon_url: Some(format!("https://a.ppy.sh/{osu_id}")),
            ..Self::new(username)
        }
    }

    /// osu! itself, for what nobody on the planner did: osu!'s events, groups, users found there
    pub fn osu() -> Self {
        Self::new("osu!")
    }

    /// The planner itself
    pub fn planner() -> Self {
        Self::new("Nomination Planner")
    }
}

impl Embed {
    /// An empty message of this colour, to fill with the methods below
    pub fn new(color: EmbedColor) -> Self {
        Self {
            title: None,
            description: String::new(),
            color: color.value(),
            thumbnail: None,
            footer: None,
        }
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(cut_off(title, TITLE_MAX_LENGTH));
        self
    }

    /// The lines of the description, cut off at Discord's limit. Empty lines are left out.
    pub fn lines<S: AsRef<str>>(mut self, lines: impl IntoIterator<Item = S>) -> Self {
        let lines: Vec<String> = lines
            .into_iter()
            .map(|line| line.as_ref().to_owned())
            .filter(|line| !line.is_empty())
            .collect();
        self.description = cut_off(&lines.join("\n"), DESCRIPTION_MAX_LENGTH);
        self
    }

    pub fn thumbnail(mut self, thumbnail: EmbedThumbnail) -> Self {
        self.thumbnail = Some(thumbnail);
        self
    }

    /// Who did it; `None` leaves the footer out
    pub fn footer(mut self, footer: impl Into<Option<EmbedFooter>>) -> Self {
        self.footer = footer.into();
        self
    }

    /// A reply to a slash command, with a description and colour only
    pub fn reply(description: impl Into<String>, color: u32) -> Self {
        Self {
            description: description.into(),
            color,
            ..Self::new(EmbedColor::Blue)
        }
    }
}

/// `java.awt.Color.RED` and `GREEN`, which the slash command replies use, not the `EmbedColor`s of the same name.
pub const AWT_RED: u32 = 0xFF0000;
pub const AWT_GREEN: u32 = 0x00FF00;

/// Cuts `text` off at `max` characters, ending in "…". Characters are counted in UTF-16 like the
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

/// The colours of the messages, the values of Kotlin's `EmbedColor`.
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
