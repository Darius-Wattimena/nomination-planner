//! Words and icons of the Discord messages, Kotlin's `Constants.kt` and `DiscordUtil.kt`

use crate::model::{Beatmap, BeatmapStatus, Gamemode};

pub const RANKED_STATUS_ICON: &str = "💖";
pub const QUALIFY_STATUS_ICON: &str = "❤";
pub const NOMINATE_STATUS_ICON: &str = "💭";
pub const DISQUALIFY_STATUS_ICON: &str = "💔";
pub const RESET_STATUS_ICON: &str = "\u{1F5EF}";
pub const GRAVED_STATUS_ICON: &str = "\u{1F5D1}";
pub const UNFINISHED_STATUS_ICON: &str = "🔨";
pub const PENDING_STATUS_ICON: &str = "⏳";

pub const CHANGE_BEATMAP_NOTE_ICON: &str = "\u{1F5D2}";
pub const CREATED_BEATMAP_ICON: &str = "🌟";
pub const DELETED_BEATMAP_ICON: &str = "🐒";
pub const ADDED_NOMINATOR_ICON: &str = "✅";
pub const REMOVED_NOMINATOR_ICON: &str = "❌";

pub const fn status_icon(status: BeatmapStatus) -> &'static str {
    match status {
        BeatmapStatus::Qualified => QUALIFY_STATUS_ICON,
        BeatmapStatus::Nominated => NOMINATE_STATUS_ICON,
        BeatmapStatus::Disqualified => DISQUALIFY_STATUS_ICON,
        BeatmapStatus::Reset => RESET_STATUS_ICON,
        BeatmapStatus::Pending => PENDING_STATUS_ICON,
        BeatmapStatus::Ranked => RANKED_STATUS_ICON,
        BeatmapStatus::Graved => GRAVED_STATUS_ICON,
        BeatmapStatus::Unfinished => UNFINISHED_STATUS_ICON,
    }
}

/// Like the website names it
pub const fn readable_status(status: BeatmapStatus) -> &'static str {
    match status {
        BeatmapStatus::Graved => "Graveyard",
        other => other.as_str(),
    }
}

/// catch instead of fruits
pub const fn readable_gamemode(gamemode: Gamemode) -> &'static str {
    match gamemode {
        Gamemode::Fruits => "catch",
        other => other.as_str(),
    }
}

/// `osu, catch`
pub fn readable_gamemodes(gamemodes: impl IntoIterator<Item = Gamemode>) -> String {
    gamemodes
        .into_iter()
        .map(readable_gamemode)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The beatmap and its mapper, as shown below every message about it
pub fn describe(beatmap: &Beatmap) -> String {
    format!(
        "\n**[{} - {}](https://osu.ppy.sh/beatmapsets/{})**\nMapped by [{}](https://osu.ppy.sh/users/{})",
        beatmap.artist, beatmap.title, beatmap.osu_id, beatmap.mapper, beatmap.mapper_id
    )
}
