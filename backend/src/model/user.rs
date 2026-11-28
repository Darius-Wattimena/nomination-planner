use serde::{Deserialize, Serialize};

use super::{Gamemode, Id, Role};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub osu_id: Id,
    pub username: Box<str>,
    pub gamemodes: Box<[UserGamemode]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restricted: Option<bool>,
    /// Modes chosen by the user themselves, for someone without a role in a mode. Never gives permission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interests: Option<Box<[Gamemode]>>,
}

impl User {
    /// Not restricted and without interests
    pub fn new(
        osu_id: impl Into<Id>,
        username: &str,
        gamemodes: impl Into<Box<[UserGamemode]>>,
    ) -> Self {
        User {
            osu_id: osu_id.into(),
            username: username.into(),
            gamemodes: gamemodes.into(),
            restricted: None,
            interests: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UserGamemode {
    pub gamemode: Gamemode,
    pub role: Role,
}

impl UserGamemode {
    pub const fn new(gamemode: Gamemode, role: Role) -> Self {
        UserGamemode { gamemode, role }
    }
}
