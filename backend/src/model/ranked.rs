use std::collections::BTreeMap;

use serde::Serialize;

use super::{Gamemode, Id};

/// Every ranked beatmap with only what the statistics need, or what changed since an earlier update, as `/v2/planner/ranked`
/// answers
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedUpdate {
    pub token: String,
    pub is_complete: bool,
    /// The names of whoever is mentioned by id. An object, whose order means nothing.
    pub names: BTreeMap<Id, Box<str>>,
    pub beatmaps: Vec<RankedBeatmap>,
    /// Deleted, or not ranked anymore
    pub removed: Vec<Id>,
}

/// Sent for every ranked beatmap of the history, so with names of one letter and times in seconds since 1970, which is a quarter
/// of the size of whole words and dates as text
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RankedBeatmap {
    #[serde(rename = "i")]
    pub id: Id,
    #[serde(rename = "t")]
    pub title: Box<str>,
    #[serde(rename = "m")]
    pub mapper: Id,
    #[serde(rename = "r", skip_serializing_if = "Option::is_none")]
    pub ranked: Option<i64>,
    #[serde(rename = "n")]
    pub modes: Vec<RankedMode>,
    /// When it was added to the planner, to know how long it took to get ranked
    #[serde(rename = "a", skip_serializing_if = "Option::is_none")]
    pub added: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RankedMode {
    #[serde(rename = "g")]
    pub mode: Gamemode,
    #[serde(rename = "b")]
    pub by: Vec<Id>,
}
