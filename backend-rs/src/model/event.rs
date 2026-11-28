use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{BeatmapStatus, Gamemode, Id, Time, User};

named_enum! {
    /// What happened to a beatmap, so its history can be shown. Only kept from the release that started recording them.
    pub enum BeatmapEventType {
        Added = "Added",
        NominatorJoined = "NominatorJoined",
        NominatorLeft = "NominatorLeft",
        NominatorReplaced = "NominatorReplaced",
        NoteChanged = "NoteChanged",
        /// Changed by an admin, or by an event of osu!
        StatusChanged = "StatusChanged",
        ModeAdded = "ModeAdded",
        ModeRemoved = "ModeRemoved",
        Synced = "Synced",
    }
}

named_enum! {
    /// The events of https://osu.ppy.sh/beatmapsets/events the planner follows, stored and answered by these names. The osu!
    /// client reads osu!'s own names with [`BeatmapsetEventType::from_osu_name`].
    pub enum BeatmapsetEventType {
        Nominate = "NOMINATE",
        Qualify = "QUALIFY",
        Rank = "RANK",
        NominationReset = "NOMINATION_RESET",
        /// One for each nominator who lost their nomination by a reset or disqualification
        NominationResetReceived = "NOMINATION_RESET_RECEIVED",
        Disqualify = "DISQUALIFY",
    }
}

impl BeatmapsetEventType {
    /// The name osu! gives it
    pub const fn osu_name(self) -> &'static str {
        match self {
            BeatmapsetEventType::Nominate => "nominate",
            BeatmapsetEventType::Qualify => "qualify",
            BeatmapsetEventType::Rank => "rank",
            BeatmapsetEventType::NominationReset => "nomination_reset",
            BeatmapsetEventType::NominationResetReceived => "nomination_reset_received",
            BeatmapsetEventType::Disqualify => "disqualify",
        }
    }

    /// `None` for the events the planner doesn't follow
    pub fn from_osu_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.osu_name() == name)
    }
}

/// Something that happened to a beatmap. Its JSON is that of the export of the Kotlin backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatmapEvent {
    pub beatmap_id: Id,
    #[serde(rename = "type")]
    pub kind: BeatmapEventType,
    pub at: Time,
    /// Who did it, on the planner or on osu!. `None` for what osu! or the planner did by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<Id>,
    #[serde(default)]
    pub gamemodes: Vec<Gamemode>,
    /// Who joined or left, or who replaced someone
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nominator_id: Option<Id>,
    /// Who was replaced
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_nominator_id: Option<Id>,
    /// The status afterwards, for a sync only when it changed
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<BeatmapStatus>,
    /// The event of osu! that changed the status, `None` when changed on the planner
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osu_event: Option<BeatmapsetEventType>,
}

impl BeatmapEvent {
    /// Without a user, gamemodes, nominators, status or event of osu!
    pub fn new(beatmap_id: impl Into<Id>, kind: BeatmapEventType, at: Time) -> Self {
        BeatmapEvent {
            beatmap_id: beatmap_id.into(),
            kind,
            at,
            user_id: None,
            gamemodes: Vec::new(),
            nominator_id: None,
            old_nominator_id: None,
            status: None,
            osu_event: None,
        }
    }
}

/// The same with the users, as `/v2/beatmap/{id}/events` answers
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExposedBeatmapEvent {
    #[serde(rename = "type")]
    pub kind: BeatmapEventType,
    pub at: Time,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<Arc<User>>,
    pub gamemodes: Vec<Gamemode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nominator: Option<Arc<User>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_nominator: Option<Arc<User>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<BeatmapStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub osu_event: Option<BeatmapsetEventType>,
}
