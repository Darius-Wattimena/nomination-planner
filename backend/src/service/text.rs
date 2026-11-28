//! Words and icons of the Discord messages, and the parts every message about a beatmap shares. See
//! `crate::discord::embed` for the layout.

use crate::discord::{Embed, EmbedColor, EmbedFooter, EmbedThumbnail, ModeIcons};
use crate::model::{Beatmap, BeatmapStatus, Gamemode, Time, User};

pub const ADDED_BEATMAP_ICON: &str = "🌟";
pub const DELETED_BEATMAP_ICON: &str = "🗑️";
pub const NOTE_ICON: &str = "📝";
pub const ADDED_ICON: &str = "✅";
pub const REMOVED_ICON: &str = "❌";
pub const REPLACED_ICON: &str = "🔄";
pub const REASON_ICON: &str = "💬";
pub const NEW_USER_ICON: &str = "👤";
pub const RESTRICTED_USER_ICON: &str = "⚠️";
pub const CHANGED_ROLE_ICON: &str = "🔁";

/// How long a note or reason may be in a message, in characters
pub const SHORT_TEXT_LENGTH: usize = 150;

/// A coloured circle for each status, close to the colours osu! gives them
pub const fn status_icon(status: BeatmapStatus) -> &'static str {
    match status {
        BeatmapStatus::Pending => "🟡",
        BeatmapStatus::Unfinished => "🟠",
        BeatmapStatus::Nominated => "🟣",
        BeatmapStatus::Qualified => "🔵",
        BeatmapStatus::Ranked => "🟢",
        BeatmapStatus::Disqualified => "🔴",
        BeatmapStatus::Reset => "🟤",
        BeatmapStatus::Graved => "⚫",
    }
}

/// Like the website names it
pub const fn readable_status(status: BeatmapStatus) -> &'static str {
    match status {
        BeatmapStatus::Graved => "Graveyard",
        other => other.as_str(),
    }
}

/// `Artist - Title`
pub fn beatmap_title(beatmap: &Beatmap) -> String {
    format!("{} - {}", beatmap.artist, beatmap.title)
}

pub fn beatmap_url(beatmap: &Beatmap) -> String {
    format!("https://osu.ppy.sh/beatmapsets/{}", beatmap.osu_id)
}

pub fn profile_url(osu_id: impl std::fmt::Display) -> String {
    format!("https://osu.ppy.sh/users/{osu_id}")
}

/// A user's name linking to their osu! profile
pub fn user_link(user: &User) -> String {
    format!(
        "[{}]({})",
        escape_markdown(&user.username),
        profile_url(&user.osu_id)
    )
}

/// Who did something, in the footer of its message: someone the planner knows with a valid osu! id, with their avatar.
/// `None` for someone else, which leaves the footer out.
pub fn footer_of(user: Option<&User>) -> Option<EmbedFooter> {
    let user = user?;
    super::osu_id(&user.osu_id).map(|id| EmbedFooter::user(&user.username, id))
}

/// `**[Artist - Title](link)**`
pub fn beatmap_line(beatmap: &Beatmap) -> String {
    format!(
        "**[{}]({})**",
        escape_markdown(&beatmap_title(beatmap)),
        beatmap_url(beatmap)
    )
}

/// `Mapped by <mapper> <the icons of the beatmap's gamemodes>`, the mapper linking to their osu! profile
pub fn mapped_by_line(beatmap: &Beatmap, icons: &ModeIcons) -> String {
    let line = format!(
        "Mapped by [{}]({})",
        escape_markdown(&beatmap.mapper),
        profile_url(&beatmap.mapper_id)
    );
    let tag = icons.tag(beatmap.gamemodes.iter().map(|it| it.gamemode));
    if tag.is_empty() {
        line
    } else {
        format!("{line} {tag}")
    }
}

/// A line that applies to one or more gamemodes, ending with their icons
pub fn with_modes(
    line: &str,
    icons: &ModeIcons,
    gamemodes: impl IntoIterator<Item = Gamemode>,
) -> String {
    let tag = icons.tag(gamemodes);
    if tag.is_empty() {
        line.to_owned()
    } else {
        format!("{line} {tag}")
    }
}

/// A message about a beatmap: these lines saying what changed, then the beatmap and its mapper, its cover as the thumbnail
/// and who did it in the footer
pub fn beatmap_embed<S: AsRef<str>>(
    beatmap: &Beatmap,
    color: EmbedColor,
    footer: Option<EmbedFooter>,
    icons: &ModeIcons,
    changes: impl IntoIterator<Item = S>,
) -> Embed {
    let mut lines: Vec<String> = changes
        .into_iter()
        .map(|it| it.as_ref().to_owned())
        .collect();
    lines.push(beatmap_line(beatmap));
    lines.push(mapped_by_line(beatmap, icons));
    Embed::new(color)
        .lines(lines)
        .thumbnail(EmbedThumbnail::beatmap(&beatmap.osu_id))
        .footer(footer)
}

/// Discord shows it in the reader's own words and time zone, like "3 days ago"
pub fn relative_time(time: Time) -> String {
    format!("<t:{}:R>", time.seconds())
}

/// A note or reason on one line, cut off at [`SHORT_TEXT_LENGTH`], without markdown of its own
pub fn short_text(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    escape_markdown(&crate::discord::embed::cut_off(
        &one_line,
        SHORT_TEXT_LENGTH,
    ))
}

/// Shows text as it is, where Discord would read markdown, links, emojis or timestamps in it
pub fn escape_markdown(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(
            character,
            '\\' | '*' | '_' | '~' | '`' | '|' | '[' | ']' | '(' | ')' | '<' | '>' | '#'
        ) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_one_line_without_markdown() {
        assert_eq!(
            short_text("needs **more**\n\n  work_on <t:1:R>"),
            "needs \\*\\*more\\*\\* work\\_on \\<t:1:R\\>"
        );
        let long = short_text(&"word ".repeat(100));
        assert_eq!(long.chars().count(), SHORT_TEXT_LENGTH);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn relative_times_are_in_seconds() {
        assert_eq!(
            relative_time(Time::from_millis(1_700_000_000_999)),
            "<t:1700000000:R>"
        );
    }
}
