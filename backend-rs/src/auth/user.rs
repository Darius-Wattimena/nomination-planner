//! Who someone is and what they may do: the users logging in needs (`UserService`), and the roles of `RoleUtil`.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::BoxFuture;

/// A user of the planner, as `/v2/session` answers it.
///
/// Mirrors the data layer's `model::User` (the Kotlin `User`), and is replaced by it once phase 1 is merged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub osu_id: String,
    pub username: String,
    pub gamemodes: Vec<UserGamemode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restricted: Option<bool>,
    /// Modes chosen by the user themselves. Never gives permission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interests: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserGamemode {
    pub gamemode: String,
    pub role: OsuRole,
}

/// What someone is in a gamemode. Mirrors the data layer's `model::Role`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OsuRole {
    Mapper,
    Former,
    Nominator,
    Probation,
    NominationAssessment,
}

/// What a role allows on the planner, as `@RolesAllowed` names them
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Permission {
    Viewer,
    Editor,
    Admin,
    /// Only for the developers, who may also export and import beatmaps, which can change a lot at once
    Developer,
}

/// The highest role of someone and what it allows, as `/v2/session` answers it
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RolePermission {
    pub osu_role: OsuRole,
    /// In the order of the Kotlin backend's sets, which the website shows
    pub roles: Vec<Permission>,
}

impl RolePermission {
    pub fn allows(&self, permission: Permission) -> bool {
        self.roles.contains(&permission)
    }

    /// `getRolePermissions`
    pub fn of_role(osu_role: OsuRole) -> Self {
        use Permission::*;
        let roles = match osu_role {
            OsuRole::Mapper | OsuRole::Former => vec![Viewer],
            OsuRole::Nominator | OsuRole::Probation => vec![Viewer, Editor],
            OsuRole::NominationAssessment => vec![Admin, Viewer, Editor],
        };
        Self { osu_role, roles }
    }

    /// `getHighestRoleForUser`: a developer may do everything whatever their roles on osu! are, everyone else gets what their
    /// highest role in any gamemode allows. Nobody known is a mapper.
    pub fn of_user(user: Option<&User>, developers: &[String]) -> Self {
        let Some(user) = user else {
            return Self::of_role(OsuRole::Mapper);
        };
        if developers.contains(&user.osu_id) {
            let mut admin = Self::of_role(OsuRole::NominationAssessment);
            admin.roles.push(Permission::Developer);
            return admin;
        }
        Self::of_role(highest_role(user.gamemodes.iter().map(|mode| mode.role)))
    }
}

/// `getHighestRole`: a restricted user has no gamemodes, so is a mapper (quirk 7: they can log in with viewer rights)
pub fn highest_role(roles: impl IntoIterator<Item = OsuRole>) -> OsuRole {
    let roles: Vec<OsuRole> = roles.into_iter().collect();
    [
        OsuRole::NominationAssessment,
        OsuRole::Nominator,
        OsuRole::Probation,
        OsuRole::Former,
    ]
    .into_iter()
    .find(|role| roles.contains(role))
    .unwrap_or(OsuRole::Mapper)
}

/// How a login went, for the message to the developer (`AuthService.logLogin`)
#[derive(Debug, Clone, Copy)]
pub enum LoginReport<'a> {
    LoggedIn(&'a User),
    /// Anything but someone choosing not to log in at osu!, which isn't reported
    Failed(&'a str),
}

/// The users logging in needs.
///
/// The data layer's `UserDataSource` (with `UserService`) implements this once it is merged; until then [`InMemoryUsers`]
/// takes its place. Wired in `main.rs`.
pub trait LoginUsers: Send + Sync + 'static {
    /// `UserService.findUserById`: the user the planner knows, `None` for someone it doesn't, who is then not logged in.
    fn find_user<'a>(&'a self, osu_id: &'a str) -> BoxFuture<'a, Option<User>>;

    /// `UserService.forceFindUserById(token, osuId, logEventToDiscord = false, wait = REQUEST)`: asks osu! about someone who
    /// is logging in, with their own token, and saves what osu! tells. `None` when osu! can't be asked, then logging in uses
    /// what the planner knows of them.
    fn save_from_osu<'a>(
        &'a self,
        access_token: &'a str,
        osu_id: &'a str,
    ) -> BoxFuture<'a, Option<User>>;

    /// `AuthService.logLogin`: tells the developer on Discord who logged in, or that logging in failed. Logs it by default.
    fn report_login<'a>(&'a self, report: LoginReport<'a>) -> BoxFuture<'a, ()> {
        match report {
            LoginReport::LoggedIn(user) => tracing::info!("{} logged in", user.username),
            LoginReport::Failed(reason) => tracing::warn!("Logging in failed: {reason}"),
        }
        Box::pin(async {})
    }
}

/// Users kept in memory, for the tests, and for `main.rs` until the data layer is merged.
#[derive(Default)]
pub struct InMemoryUsers {
    users: Mutex<HashMap<String, User>>,
    /// What osu! tells about someone logging in, `None` for osu! being unavailable
    on_osu: Mutex<HashMap<String, User>>,
    reports: Mutex<Vec<String>>,
}

impl InMemoryUsers {
    pub fn new(users: impl IntoIterator<Item = User>) -> Self {
        let this = Self::default();
        for user in users {
            this.add(user);
        }
        this
    }

    pub fn add(&self, user: User) {
        lock(&self.users).insert(user.osu_id.clone(), user);
    }

    pub fn remove(&self, osu_id: &str) {
        lock(&self.users).remove(osu_id);
    }

    /// What osu! answers about this user while they log in; without it osu! is unavailable
    pub fn on_osu(&self, user: User) {
        lock(&self.on_osu).insert(user.osu_id.clone(), user);
    }

    /// The logins reported so far, as `LoggedIn <name>` or `Failed: <reason>`
    pub fn reports(&self) -> Vec<String> {
        lock(&self.reports).clone()
    }
}

impl LoginUsers for InMemoryUsers {
    fn find_user<'a>(&'a self, osu_id: &'a str) -> BoxFuture<'a, Option<User>> {
        let user = lock(&self.users).get(osu_id).cloned();
        Box::pin(async move { user })
    }

    fn save_from_osu<'a>(
        &'a self,
        _access_token: &'a str,
        osu_id: &'a str,
    ) -> BoxFuture<'a, Option<User>> {
        let user = lock(&self.on_osu).get(osu_id).cloned();
        if let Some(user) = &user {
            self.add(user.clone());
        }
        Box::pin(async move { user })
    }

    fn report_login<'a>(&'a self, report: LoginReport<'a>) -> BoxFuture<'a, ()> {
        let line = match report {
            LoginReport::LoggedIn(user) => format!("LoggedIn {}", user.username),
            LoginReport::Failed(reason) => format!("Failed: {reason}"),
        };
        lock(&self.reports).push(line);
        Box::pin(async {})
    }
}

/// A poisoned lock only means another request panicked halfway; the map itself is still whole.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: &str, roles: &[OsuRole]) -> User {
        User {
            osu_id: id.into(),
            username: id.into(),
            gamemodes: roles
                .iter()
                .map(|role| UserGamemode {
                    gamemode: "osu".into(),
                    role: *role,
                })
                .collect(),
            restricted: None,
            interests: None,
        }
    }

    #[test]
    fn roles_like_role_util() {
        use OsuRole::*;
        use Permission::*;
        let developers = vec!["99".to_string()];
        let of = |roles: &[OsuRole]| RolePermission::of_user(Some(&user("1", roles)), &developers);

        assert_eq!(of(&[]).roles, vec![Viewer]);
        assert_eq!(of(&[Former]).osu_role, Former);
        assert_eq!(of(&[Former, Probation]).roles, vec![Viewer, Editor]);
        assert_eq!(of(&[Nominator, Probation]).osu_role, Nominator);
        assert_eq!(
            of(&[Mapper, NominationAssessment]).roles,
            vec![Admin, Viewer, Editor]
        );
        assert_eq!(
            RolePermission::of_user(None, &developers).roles,
            vec![Viewer]
        );

        let developer = RolePermission::of_user(Some(&user("99", &[Mapper])), &developers);
        assert_eq!(developer.osu_role, NominationAssessment);
        assert_eq!(developer.roles, vec![Admin, Viewer, Editor, Developer]);
    }
}
