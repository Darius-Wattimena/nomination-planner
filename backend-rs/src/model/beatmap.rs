use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{BeatmapPage, BeatmapStatus, Gamemode, Id, Time, User};

/// A beatmap set on the planner. Its JSON is that of the export of the Kotlin backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Beatmap {
    pub osu_id: Id,
    pub artist: Box<str>,
    pub title: Box<str>,
    /// Empty without one
    pub note: Box<str>,
    /// The name of the mapper
    pub mapper: Box<str>,
    pub mapper_id: Id,
    pub status: BeatmapStatus,
    pub gamemodes: Box<[BeatmapGamemode]>,
    pub date_added: Time,
    pub date_updated: Time,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_ranked: Option<Time>,
    /// The gamemodes that can be the main one, which is the only one that needs two nominations. `None` when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_gamemodes: Option<Box<[Gamemode]>>,
}

impl Beatmap {
    /// Neither ranked nor in the graveyard, so it is shown on the planner
    pub fn is_in_progress(&self) -> bool {
        self.status.is_in_progress()
    }

    pub fn gamemode(&self, gamemode: Gamemode) -> Option<&BeatmapGamemode> {
        self.gamemodes.iter().find(|it| it.gamemode == gamemode)
    }

    /// Everything but the time of the last change is the same, so changing one into the other would change nothing
    pub fn same_apart_from_update(&self, other: &Beatmap) -> bool {
        let Beatmap {
            osu_id,
            artist,
            title,
            note,
            mapper,
            mapper_id,
            status,
            gamemodes,
            date_added,
            date_updated: _,
            date_ranked,
            main_gamemodes,
        } = self;
        *osu_id == other.osu_id
            && *artist == other.artist
            && *title == other.title
            && *note == other.note
            && *mapper == other.mapper
            && *mapper_id == other.mapper_id
            && *status == other.status
            && *gamemodes == other.gamemodes
            && *date_added == other.date_added
            && *date_ranked == other.date_ranked
            && *main_gamemodes == other.main_gamemodes
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatmapGamemode {
    pub gamemode: Gamemode,
    /// Two or more, a missing nominator fills a place. Old ranked beatmaps can have more than two.
    pub nominators: Box<[BeatmapNominator]>,
    /// osu! didn't tell who nominated this gamemode, so it was worked out from their other nominations
    #[serde(default)]
    pub guessed: bool,
}

impl BeatmapGamemode {
    pub fn new(gamemode: Gamemode, nominators: impl Into<Box<[BeatmapNominator]>>) -> Self {
        BeatmapGamemode {
            gamemode,
            nominators: nominators.into(),
            guessed: false,
        }
    }

    pub fn has_any_nomination(&self) -> bool {
        self.nominators
            .iter()
            .any(|nominator| nominator.has_nominated)
    }

    pub fn has_all_nominations(&self) -> bool {
        self.nominators
            .iter()
            .all(|nominator| nominator.has_nominated)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatmapNominator {
    pub nominator_id: Id,
    pub has_nominated: bool,
}

impl BeatmapNominator {
    /// The open spot of a nominator
    pub const MISSING: BeatmapNominator = BeatmapNominator::new(Id::MISSING, false);

    pub const fn new(nominator_id: Id, has_nominated: bool) -> Self {
        BeatmapNominator {
            nominator_id,
            has_nominated,
        }
    }
}

/// A beatmap with its users, as `/v2/beatmap` answers
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExposedBeatmap {
    pub osu_id: Id,
    pub artist: Box<str>,
    pub title: Box<str>,
    pub note: Box<str>,
    pub mapper: Arc<User>,
    pub status: BeatmapStatus,
    pub gamemodes: Vec<ExposedBeatmapGamemode>,
    pub date_added: Time,
    pub date_updated: Time,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_ranked: Option<Time>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_gamemodes: Option<Box<[Gamemode]>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExposedBeatmapGamemode {
    pub gamemode: Gamemode,
    pub nominators: Vec<ExposedBeatmapNominator>,
    /// `Some(true)` when who nominated this gamemode was worked out from their other nominations, as osu! didn't tell. Left
    /// out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guessed: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExposedBeatmapNominator {
    pub nominator: Arc<User>,
    pub has_nominated: bool,
}

/// A beatmap to add, as the website sends it
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewBeatmap {
    pub osu_id: Id,
    pub gamemodes: Vec<Gamemode>,
}

/// What the website looks for on a page of beatmaps, a filter that is left out or empty finds everything
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeatmapFilter {
    pub page: BeatmapPage,
    /// Part of the artist, title or mapper name
    pub search: Option<String>,
    /// Beatmaps any of them is a nominator of
    pub nominators: Option<HashSet<Id>>,
    /// Beatmaps with any of these gamemodes
    pub gamemodes: Option<HashSet<Gamemode>>,
}

/// How often someone nominated together with another nominator, of a profile
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileStatisticsPairInfo {
    pub osu_id: Id,
    pub name: Box<str>,
    pub pairing_pending: u32,
    pub pairing_ranked: u32,
    pub pairing_graved: u32,
}
