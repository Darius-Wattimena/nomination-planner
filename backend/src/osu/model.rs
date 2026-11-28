//! What osu! answers, as far as the planner reads it. Field names are osu!'s own.
//!
//! Like Jackson in the Kotlin backend: ids may come as numbers or as text, unknown fields are ignored, and a list that is
//! missing (or `null`) is empty.

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize};

/// A token of osu!, of the planner itself or of someone who logged in
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthToken {
    pub token_type: String,
    pub expires_in: i64,
    pub access_token: String,
}

/// A page of the search of osu!, the next one is found with the cursor
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct BeatmapSetSearch {
    #[serde(default, deserialize_with = "null_as_default")]
    pub beatmapsets: Vec<BeatmapSet>,
    /// Missing on the last page
    #[serde(default)]
    pub cursor_string: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatmapSet {
    #[serde(deserialize_with = "flexible::id")]
    pub id: u32,
    pub title: String,
    pub artist: String,
    pub creator: String,
    #[serde(deserialize_with = "flexible::id")]
    pub user_id: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub current_nominations: Vec<CurrentNomination>,
    pub ranked: i32,
    #[serde(default)]
    pub ranked_date: Option<Timestamp>,
    pub last_updated: Timestamp,
    #[serde(default, deserialize_with = "null_as_default")]
    pub beatmaps: Vec<Beatmap>,
    #[serde(default)]
    pub nominations_summary: Option<NominationsSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NominationsSummary {
    #[serde(default)]
    pub eligible_main_rulesets: Option<Vec<String>>,
    /// Nominations it has now, 0 on beatmap sets from before about 2017
    #[serde(default)]
    pub current: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentNomination {
    /// Missing on nominations from before osu! kept the gamemodes, about 2022
    #[serde(default)]
    pub rulesets: Option<Vec<String>>,
    pub reset: bool,
    #[serde(alias = "userId", deserialize_with = "flexible::id")]
    pub user_id: u32,
}

/// One difficulty of a beatmap set
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beatmap {
    pub total_length: u32,
    #[serde(deserialize_with = "flexible::id")]
    pub user_id: u32,
    pub mode: Gamemode,
    pub version: String,
}

/// A gamemode as osu! names it. Replace by the planner's own gamemode of `model/` once that exists, they're the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gamemode {
    Osu,
    Taiko,
    Fruits,
    Mania,
}

/// A page of <https://osu.ppy.sh/beatmapsets/events>, newest first
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct BeatmapsetEvents {
    #[serde(default, deserialize_with = "null_as_default")]
    pub events: Vec<BeatmapsetEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeatmapsetEvent {
    pub id: u64,
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(default)]
    pub comment: Option<Comment>,
    pub created_at: Timestamp,
    /// Who did it, missing for what osu! does itself, like qualifying and ranking
    #[serde(default, deserialize_with = "flexible::optional_id")]
    pub user_id: Option<u32>,
    /// Missing when the beatmap set is deleted
    #[serde(default)]
    pub beatmapset: Option<EventBeatmapset>,
}

impl BeatmapsetEvent {
    pub fn kind(&self) -> Option<BeatmapsetEventType> {
        BeatmapsetEventType::ALL
            .into_iter()
            .find(|it| it.osu_name() == self.event_type)
    }
}

/// The comment of an event. Old resets and disqualifications have only their reason as the comment, read as a comment
/// without modes; newer ones name the discussion that holds the reason.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Comment {
    /// The gamemodes of a nomination
    pub modes: Option<Vec<String>>,
    /// The discussion of a newer reset or disqualification
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beatmap_discussion_id: Option<u64>,
    /// The reason of an old reset or disqualification, which was the whole comment
    #[serde(skip)]
    pub reason: Option<String>,
}

impl<'de> Deserialize<'de> for Comment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Object {
            #[serde(default)]
            modes: Option<Vec<String>>,
            #[serde(default)]
            beatmap_discussion_id: Option<u64>,
        }

        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            Object(Object),
            Text(String),
        }

        Ok(match Either::deserialize(deserializer)? {
            Either::Object(object) => Self {
                modes: object.modes,
                beatmap_discussion_id: object.beatmap_discussion_id,
                reason: None,
            },
            Either::Text(reason) => Self {
                modes: None,
                beatmap_discussion_id: None,
                reason: Some(reason),
            },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventBeatmapset {
    #[serde(deserialize_with = "flexible::id")]
    pub id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BeatmapsetEventType {
    Nominate,
    Qualify,
    Rank,
    NominationReset,
    /// One for each nominator who lost their nomination by a reset or disqualification
    NominationResetReceived,
    Disqualify,
}

impl BeatmapsetEventType {
    /// In the order the Kotlin backend asks osu! for them
    pub const ALL: [Self; 6] = [
        Self::Nominate,
        Self::Qualify,
        Self::Rank,
        Self::NominationReset,
        Self::NominationResetReceived,
        Self::Disqualify,
    ];

    pub fn osu_name(self) -> &'static str {
        match self {
            Self::Nominate => "nominate",
            Self::Qualify => "qualify",
            Self::Rank => "rank",
            Self::NominationReset => "nomination_reset",
            Self::NominationResetReceived => "nomination_reset_received",
            Self::Disqualify => "disqualify",
        }
    }
}

/// A page of <https://osu.ppy.sh/groups/history>, newest first
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GroupHistory {
    #[serde(default, deserialize_with = "null_as_default")]
    pub events: Vec<GroupEvent>,
    /// Gives the next (older) page, missing on the last one
    #[serde(default)]
    pub cursor_string: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupEvent {
    pub id: u64,
    #[serde(rename = "type")]
    pub event_type: String,
    #[serde(deserialize_with = "flexible::id")]
    pub group_id: u32,
    #[serde(default, deserialize_with = "flexible::optional_id")]
    pub user_id: Option<u32>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub group_name: Option<String>,
    #[serde(default)]
    pub playmodes: Option<Vec<String>>,
    pub created_at: Timestamp,
}

impl GroupEvent {
    pub fn kind(&self) -> Option<GroupEventType> {
        GroupEventType::ALL
            .into_iter()
            .find(|it| it.osu_name() == self.event_type)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupEventType {
    UserAdd,
    UserRemove,
    UserAddPlaymodes,
    UserRemovePlaymodes,
}

impl GroupEventType {
    pub const ALL: [Self; 4] = [
        Self::UserAdd,
        Self::UserRemove,
        Self::UserAddPlaymodes,
        Self::UserRemovePlaymodes,
    ];

    pub fn osu_name(self) -> &'static str {
        match self {
            Self::UserAdd => "user_add",
            Self::UserRemove => "user_remove",
            Self::UserAddPlaymodes => "user_add_playmodes",
            Self::UserRemovePlaymodes => "user_remove_playmodes",
        }
    }
}

/// A user of osu!, also who logged in (`/me`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Me {
    #[serde(deserialize_with = "flexible::id")]
    pub id: u32,
    pub username: String,
    #[serde(default)]
    pub groups: Option<Vec<MeGroup>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeGroup {
    #[serde(deserialize_with = "flexible::id")]
    pub id: u32,
    #[serde(default)]
    pub playmodes: Option<Vec<String>>,
}

impl MeGroup {
    pub const NAT: u32 = 7;
    pub const BN: u32 = 28;
    pub const PBN: u32 = 32;
    pub const SUPPORTED_GROUPS: [u32; 3] = [Self::NAT, Self::BN, Self::PBN];
}

/// `null` read as the default, like a missing field
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Ids as numbers or as text, as Jackson reads them
pub(crate) mod flexible {
    use std::fmt;

    use serde::Deserializer;
    use serde::de::{Error, Visitor};

    struct IdVisitor;

    impl Visitor<'_> for IdVisitor {
        type Value = u32;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an id as a number or as text")
        }

        fn visit_u64<E: Error>(self, value: u64) -> Result<u32, E> {
            u32::try_from(value).map_err(|_| E::custom(format!("id {value} is too large")))
        }

        fn visit_i64<E: Error>(self, value: i64) -> Result<u32, E> {
            u32::try_from(value).map_err(|_| E::custom(format!("id {value} is out of range")))
        }

        fn visit_str<E: Error>(self, value: &str) -> Result<u32, E> {
            value
                .trim()
                .parse()
                .map_err(|_| E::custom(format!("id {value:?} is not a number")))
        }
    }

    pub fn id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
        deserializer.deserialize_any(IdVisitor)
    }

    pub fn optional_id<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u32>, D::Error> {
        struct OptionalVisitor;

        impl<'de> Visitor<'de> for OptionalVisitor {
            type Value = Option<u32>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an id as a number or as text, or null")
            }

            fn visit_none<E: Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D: Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                id(deserializer).map(Some)
            }
        }

        deserializer.deserialize_option(OptionalVisitor)
    }
}
