//! Who someone is and what they may do: the users logging in needs (`UserService`), and the roles of `RoleUtil`.
//!
//! The users are the data layer's [`User`] with their [`Role`]s; the planner's own [`LoginUsers`] on the user store is
//! `service::login_users::StoreLoginUsers`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::BoxFuture;
use crate::model::{Id, Role, User};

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
    pub osu_role: Role,
    /// In the order of the Kotlin backend's sets, which the website shows
    pub roles: Vec<Permission>,
}

impl RolePermission {
    pub fn allows(&self, permission: Permission) -> bool {
        self.roles.contains(&permission)
    }

    /// `getRolePermissions`
    pub fn of_role(osu_role: Role) -> Self {
        use Permission::*;
        let roles = match osu_role {
            Role::Mapper | Role::Former => vec![Viewer],
            Role::Nominator | Role::Probation => vec![Viewer, Editor],
            Role::NominationAssessment => vec![Admin, Viewer, Editor],
        };
        Self { osu_role, roles }
    }

    /// `getHighestRoleForUser`: a developer may do everything whatever their roles on osu! are, everyone else gets what their
    /// highest role in any gamemode allows. Nobody known is a mapper.
    pub fn of_user(user: Option<&User>, developers: &[String]) -> Self {
        let Some(user) = user else {
            return Self::of_role(Role::Mapper);
        };
        if developers
            .iter()
            .any(|developer| user.osu_id == developer.as_str())
        {
            let mut admin = Self::of_role(Role::NominationAssessment);
            admin.roles.push(Permission::Developer);
            return admin;
        }
        Self::of_role(highest_role(user.gamemodes.iter().map(|mode| mode.role)))
    }
}

/// `getHighestRole`: a restricted user has no gamemodes, so is a mapper (quirk 7: they can log in with viewer rights)
pub fn highest_role(roles: impl IntoIterator<Item = Role>) -> Role {
    let roles: Vec<Role> = roles.into_iter().collect();
    [
        Role::NominationAssessment,
        Role::Nominator,
        Role::Probation,
        Role::Former,
    ]
    .into_iter()
    .find(|role| roles.contains(role))
    .unwrap_or(Role::Mapper)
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
/// The planner's own is `service::login_users::StoreLoginUsers` on the user store, wired in `lib.rs`; [`InMemoryUsers`] is
/// for the tests of logging in.
pub trait LoginUsers: Send + Sync + 'static {
    /// `UserService.findUserById`: the user the planner knows, `None` for someone it doesn't, who is then not logged in.
    fn find_user<'a>(&'a self, osu_id: &'a str) -> BoxFuture<'a, Option<Arc<User>>>;

    /// `UserService.forceFindUserById(token, osuId, logEventToDiscord = false, wait = REQUEST)`: asks osu! about someone who
    /// is logging in, with their own token, and saves what osu! tells. `None` when osu! can't be asked, then logging in uses
    /// what the planner knows of them.
    fn save_from_osu<'a>(
        &'a self,
        access_token: &'a str,
        osu_id: &'a str,
    ) -> BoxFuture<'a, Option<Arc<User>>>;

    /// `AuthService.logLogin`: tells the developer on Discord who logged in, or that logging in failed. Logs it by default.
    fn report_login<'a>(&'a self, report: LoginReport<'a>) -> BoxFuture<'a, ()> {
        match report {
            LoginReport::LoggedIn(user) => tracing::info!("{} logged in", user.username),
            LoginReport::Failed(reason) => tracing::warn!("Logging in failed: {reason}"),
        }
        Box::pin(async {})
    }
}

/// Users kept in memory, for the tests of logging in.
#[derive(Default)]
pub struct InMemoryUsers {
    users: Mutex<HashMap<Id, Arc<User>>>,
    /// What osu! tells about someone logging in, `None` for osu! being unavailable
    on_osu: Mutex<HashMap<Id, User>>,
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
        lock(&self.users).insert(user.osu_id.clone(), Arc::new(user));
    }

    pub fn remove(&self, osu_id: &str) {
        lock(&self.users).remove(&Id::from(osu_id));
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
    fn find_user<'a>(&'a self, osu_id: &'a str) -> BoxFuture<'a, Option<Arc<User>>> {
        let user = lock(&self.users).get(&Id::from(osu_id)).cloned();
        Box::pin(async move { user })
    }

    fn save_from_osu<'a>(
        &'a self,
        _access_token: &'a str,
        osu_id: &'a str,
    ) -> BoxFuture<'a, Option<Arc<User>>> {
        let found = lock(&self.on_osu).get(&Id::from(osu_id)).cloned();
        let user = found.map(|user| {
            let user = Arc::new(user);
            lock(&self.users).insert(user.osu_id.clone(), user.clone());
            user
        });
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
    use crate::model::{Gamemode, UserGamemode};

    fn user(id: &str, roles: &[Role]) -> User {
        let gamemodes: Vec<UserGamemode> = roles
            .iter()
            .map(|role| UserGamemode::new(Gamemode::Osu, *role))
            .collect();
        User::new(id, id, gamemodes)
    }

    #[test]
    fn roles_like_role_util() {
        use Permission::*;
        use Role::*;
        let developers = vec!["99".to_string()];
        let of = |roles: &[Role]| RolePermission::of_user(Some(&user("1", roles)), &developers);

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
