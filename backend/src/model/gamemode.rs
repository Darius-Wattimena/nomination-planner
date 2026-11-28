named_enum! {
    /// The four rulesets of osu!, by the names osu! gives them
    pub enum Gamemode {
        Osu = "osu",
        Taiko = "taiko",
        Fruits = "fruits",
        Mania = "mania",
    }
}

impl Gamemode {
    /// Like Kotlin's `Gamemode.toReadableName()`: catch instead of fruits
    pub const fn readable_name(self) -> &'static str {
        match self {
            Gamemode::Fruits => "catch",
            other => other.as_str(),
        }
    }
}
