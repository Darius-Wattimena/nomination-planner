use std::sync::Arc;

use serde::Serialize;

use super::{BeatmapStatus, Gamemode, Id, Time, User};

/// Everything that is in progress, or only what changed since an earlier update, as `/v2/planner` answers
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannerUpdate {
    /// To ask what changed since this update, has no meaning to others
    pub token: String,
    /// Contains everything, so whatever is missing does not exist (anymore)
    pub is_complete: bool,
    pub users: Vec<Arc<User>>,
    pub beatmaps: Vec<PlannerBeatmap>,
    /// Deleted, or not in progress anymore
    pub removed: Vec<Id>,
}

/// Users are only mentioned by their id, so they don't have to be repeated for every beatmap
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlannerBeatmap {
    pub id: Id,
    pub artist: Box<str>,
    pub title: Box<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<Box<str>>,
    pub mapper: Id,
    /// Only for a mapper that is not one of the users
    #[serde(rename = "mapperName", skip_serializing_if = "Option::is_none")]
    pub mapper_name: Option<Box<str>>,
    pub status: BeatmapStatus,
    pub modes: Vec<PlannerMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main: Option<Box<[Gamemode]>>,
    pub added: Time,
    pub updated: Time,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlannerMode {
    pub mode: Gamemode,
    pub by: Vec<PlannerNominator>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlannerNominator {
    pub user: Id,
    /// `Some(true)` when they nominated, left out otherwise
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
}
