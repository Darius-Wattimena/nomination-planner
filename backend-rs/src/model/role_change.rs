use serde::{Deserialize, Serialize};

use super::{Date, Gamemode, Id, groups};

named_enum! {
    /// The groups of osu! whose members could nominate (or bubble) beatmaps over the years, and the NAT
    pub enum NominationGroup {
        /// Beatmap Appreciation Team, and the Beatmap Approval Team before it
        Bat = "BAT",
        /// Mapping Assistance Team
        Mat = "MAT",
        /// Quality Assurance Team
        Qat = "QAT",
        /// Beatmap Nominators
        Bn = "BN",
        /// Probationary Beatmap Nominators
        Pbn = "PBN",
        /// Nomination Assessment Team
        Nat = "NAT",
    }
}

impl NominationGroup {
    pub fn from_osu_id(group_id: &str) -> Option<Self> {
        match group_id {
            groups::BN => Some(NominationGroup::Bn),
            groups::PBN => Some(NominationGroup::Pbn),
            groups::NAT => Some(NominationGroup::Nat),
            _ => None,
        }
    }
}

named_enum! {
    pub enum RoleChangeKind {
        Added = "Added",
        Removed = "Removed",
    }
}

named_enum! {
    pub enum RoleChangeSource {
        /// The staff log of the osu! wiki, until 27 October 2023
        StaffLog = "StaffLog",
        /// The group history of osu!, since 27 October 2023
        Osu = "Osu",
    }
}

/// Someone joining or leaving a group, or the gamemodes they have in it
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleChange {
    pub user_id: Id,
    /// As they were called back then
    pub username: Box<str>,
    pub group: NominationGroup,
    pub kind: RoleChangeKind,
    pub at: Date,
    /// The gamemodes that were added or removed, empty when not known
    #[serde(default)]
    pub gamemodes: Box<[Gamemode]>,
    pub source: RoleChangeSource,
}

impl RoleChange {
    /// The same change is only kept once, this is its `_id`
    pub fn key(&self) -> String {
        let gamemodes: Vec<&str> = self
            .gamemodes
            .iter()
            .map(|gamemode| gamemode.as_str())
            .collect();
        format!(
            "{}:{}:{}:{}:{}:{}",
            self.source,
            self.user_id,
            self.group,
            self.kind,
            self.at,
            gamemodes.join(",")
        )
    }
}
