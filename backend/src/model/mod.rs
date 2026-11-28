//! Beatmaps, users, roles, events, and the shapes of the planner's feeds. The osu! and Discord types live with their clients.
//!
//! Their JSON is the JSON of the Kotlin backend's Jackson: camelCase names, `null` fields left out (Jackson's
//! `default-property-inclusion: non_null`), osu! ids as text, times as ISO text (see [`Time`]), and the ranked feed's names of one
//! letter.
//!
//! Kept small, as every beatmap and user lives in memory: osu! ids are numbers where they can be ([`Id`]), times are one number
//! ([`Time`]), and text and lists that don't grow are boxed slices instead of `String` and `Vec`.

/// An enum whose values are written by their name, in JSON and in documents, as Jackson and the Kotlin backend do.
macro_rules! named_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($(#[$variant_meta:meta])* $variant:ident = $text:literal,)+ }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($(#[$variant_meta])* $variant,)+ }

        impl $name {
            /// Every value, in the order of the Kotlin enum
            pub const ALL: &'static [$name] = &[$($name::$variant,)+];

            /// The name as written in JSON and in documents
            pub const fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text,)+ }
            }
        }

        impl std::str::FromStr for $name {
            type Err = $crate::model::UnknownName;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($text => Ok($name::$variant),)+
                    _ => Err($crate::model::UnknownName { kind: stringify!($name), name: text.to_owned() }),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

pub(crate) use named_enum;

mod beatmap;
mod event;
mod gamemode;
mod id;
mod planner;
mod ranked;
mod role;
mod role_change;
mod status;
mod time;
mod user;

pub use beatmap::{
    Beatmap, BeatmapFilter, BeatmapGamemode, BeatmapNominator, ExposedBeatmap,
    ExposedBeatmapGamemode, ExposedBeatmapNominator, NewBeatmap, ProfileStatisticsPairInfo,
};
pub use event::{BeatmapEvent, BeatmapEventType, BeatmapsetEventType, ExposedBeatmapEvent};
pub use gamemode::Gamemode;
pub use id::Id;
pub use planner::{PlannerBeatmap, PlannerMode, PlannerNominator, PlannerUpdate};
pub use ranked::{RankedBeatmap, RankedMode, RankedUpdate};
pub use role::{Role, groups};
pub use role_change::{NominationGroup, RoleChange, RoleChangeKind, RoleChangeSource};
pub use status::{BeatmapPage, BeatmapStatus, PageLimit};
pub use time::{Date, Time};
pub use user::{User, UserGamemode};

/// A name that isn't one of an enum's, like a gamemode `"catch"`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownName {
    pub kind: &'static str,
    pub name: String,
}

impl std::fmt::Display for UnknownName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Unknown {} {:?}", self.kind, self.name)
    }
}

impl std::error::Error for UnknownName {}
