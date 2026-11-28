named_enum! {
    /// What someone is in a gamemode
    pub enum Role {
        Mapper = "Mapper",
        /// Was in a group that could nominate in this gamemode, or nominated a ranked beatmap of it. May only view, like a mapper.
        Former = "Former",
        Nominator = "Nominator",
        Probation = "Probation",
        NominationAssessment = "NominationAssessment",
    }
}

/// The ids of the osu! groups that can nominate, as osu! sends them (the Kotlin backend's `MeGroup`)
pub mod groups {
    pub const NAT: &str = "7";
    pub const BN: &str = "28";
    pub const PBN: &str = "32";
}

impl Role {
    /// In a group that can nominate right now, only these roles give more than viewing
    pub const fn can_nominate(self) -> bool {
        matches!(
            self,
            Role::Nominator | Role::Probation | Role::NominationAssessment
        )
    }

    /// The role a member of an osu! group has
    pub fn from_osu_id(group_id: &str) -> Self {
        match group_id {
            groups::NAT => Role::NominationAssessment,
            groups::BN => Role::Nominator,
            groups::PBN => Role::Probation,
            _ => Role::Mapper,
        }
    }
}
