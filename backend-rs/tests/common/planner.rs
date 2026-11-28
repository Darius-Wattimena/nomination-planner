//! Beatmaps and users to test with, like `Planner` of the Kotlin tests

use bnplanner::model::{
    Beatmap, BeatmapGamemode, BeatmapNominator, BeatmapStatus, Gamemode, Id, Time,
};

pub fn added() -> Time {
    "2024-01-01T10:00:00Z".parse().unwrap()
}

pub fn updated() -> Time {
    "2024-02-02T11:12:13.456Z".parse().unwrap()
}

pub fn time(text: &str) -> Time {
    text.parse().unwrap()
}

/// A gamemode with two nominators, nobody unless given
pub fn mode(gamemode: Gamemode, first: &str, second: &str) -> BeatmapGamemode {
    mode_nominated(gamemode, first, second, false, false)
}

pub fn mode_nominated(
    gamemode: Gamemode,
    first: &str,
    second: &str,
    first_nominated: bool,
    second_nominated: bool,
) -> BeatmapGamemode {
    BeatmapGamemode::new(
        gamemode,
        vec![
            BeatmapNominator::new(Id::from(first), first_nominated),
            BeatmapNominator::new(Id::from(second), second_nominated),
        ],
    )
}

/// A pending osu beatmap without nominators, by "Mapper" (10), added at [`added`] and updated at [`updated`]. Change it with
/// `Beatmap { status: ..., ..beatmap("1") }`.
pub fn beatmap(id: &str) -> Beatmap {
    Beatmap {
        osu_id: Id::from(id),
        artist: format!("Artist {id}").into(),
        title: format!("Title {id}").into(),
        note: "".into(),
        mapper: "Mapper".into(),
        mapper_id: Id::from("10"),
        status: BeatmapStatus::Pending,
        gamemodes: vec![mode(Gamemode::Osu, "0", "0")].into(),
        date_added: added(),
        date_updated: updated(),
        date_ranked: None,
        main_gamemodes: None,
    }
}

pub fn ids(beatmaps: &[std::sync::Arc<Beatmap>]) -> Vec<String> {
    beatmaps
        .iter()
        .map(|beatmap| beatmap.osu_id.to_string())
        .collect()
}
