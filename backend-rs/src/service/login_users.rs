//! The users logging in needs, on the user store: [`StoreLoginUsers`].
//!
//! TODO(phase 5): `save_from_osu` here is a minimal `UserService.forceFindUserById(token, osuId, logEventToDiscord = false,
//! wait = REQUEST)`, with [`from_osu`] and [`with_former`] copied from the Kotlin `UserService`. Once the phase 5
//! `service::users::UserService` is merged, call its `force_find_user_by_id` instead and remove [`from_osu`] and
//! [`with_former`] from here.

use std::sync::Arc;

use crate::auth::{BoxFuture, LoginUsers};
use crate::model::{Gamemode, Id, Role, User, UserGamemode};
use crate::osu::model::{Me, MeGroup};
use crate::osu::{OsuClient, OsuWait};
use crate::store::UserStore;

/// Logging in with the users the planner keeps in the user store, asking osu! about whoever logs in.
pub struct StoreLoginUsers {
    users: Arc<UserStore>,
    osu: Arc<OsuClient>,
}

impl StoreLoginUsers {
    pub fn new(users: Arc<UserStore>, osu: Arc<OsuClient>) -> Self {
        Self { users, osu }
    }

    /// Asks osu! with the user's own token. `None` when osu! gave no clear answer.
    async fn force_find_user_by_id(&self, token: &str, osu_id: &str) -> Option<Arc<User>> {
        let Ok(number) = osu_id.parse::<u32>() else {
            tracing::warn!("Unable to update user (osuId = {osu_id}): not an osu! id");
            return None;
        };
        let found = match self
            .osu
            .find_user_with_id(token, number, OsuWait::Request)
            .await
        {
            Ok(found) => found,
            Err(error) => {
                tracing::error!("Unable to update user (osuId = {osu_id}): {error}");
                return None;
            }
        };
        let user = match found {
            Some(me) => from_osu(&me),
            // Restricted, or an id osu! doesn't know
            None => {
                tracing::info!("[CREATE] Added restricted user (osuId = {osu_id})");
                User {
                    restricted: Some(true),
                    ..User::new(osu_id, "RESTRICTED", Vec::new())
                }
            }
        };
        match self.save_from_osu(user).await {
            Ok(user) => {
                tracing::debug!("[CREATE] Added user {} (osuId = {osu_id})", user.username);
                Some(user)
            }
            Err(error) => {
                tracing::error!("Unable to save user (osuId = {osu_id}): {error}");
                None
            }
        }
    }

    /// osu! knows nothing about the modes someone chose themselves, nor about who nominated before
    async fn save_from_osu(&self, user: User) -> crate::store::Result<Arc<User>> {
        let id = user.osu_id.clone();
        let saved = self
            .users
            .modify_user(&id, |current| {
                Some(User {
                    interests: current.and_then(|current| current.interests.clone()),
                    gamemodes: with_former(current, user.gamemodes.to_vec()).into(),
                    ..user
                })
            })
            .await?;
        Ok(saved.expect("a change is always saved"))
    }
}

impl LoginUsers for StoreLoginUsers {
    fn find_user<'a>(&'a self, osu_id: &'a str) -> BoxFuture<'a, Option<Arc<User>>> {
        let user = self.users.find_user(&Id::from(osu_id));
        Box::pin(async move { user })
    }

    fn save_from_osu<'a>(
        &'a self,
        access_token: &'a str,
        osu_id: &'a str,
    ) -> BoxFuture<'a, Option<Arc<User>>> {
        Box::pin(self.force_find_user_by_id(access_token, osu_id))
    }
}

/// `convertOsuUserToUser`: the roles of the groups that can nominate, in the gamemodes of each
pub fn from_osu(me: &Me) -> User {
    let gamemodes: Vec<UserGamemode> = me
        .groups
        .iter()
        .flatten()
        .filter(|group| MeGroup::SUPPORTED_GROUPS.contains(&group.id))
        .flat_map(|group| {
            let role = Role::from_osu_id(&group.id.to_string());
            group_gamemodes(group)
                .into_iter()
                .map(move |gamemode| UserGamemode::new(gamemode, role))
        })
        .collect();
    User::new(i64::from(me.id), &me.username, gamemodes)
}

fn group_gamemodes(group: &MeGroup) -> Vec<Gamemode> {
    let playmodes = group.playmodes.as_deref().unwrap_or_default();
    // NAT members without a gamemode have access to all of them
    if group.id == MeGroup::NAT && playmodes.is_empty() {
        return Gamemode::ALL.to_vec();
    }
    // A gamemode osu! added later is left out, the planner can't show it
    playmodes
        .iter()
        .filter_map(|mode| mode.to_lowercase().parse().ok())
        .collect()
}

/// `withFormer`: the roles of the groups someone is in now, and Former in each gamemode they nominated in before without a
/// role in it now: of a group they left, or Former already
pub fn with_former(before: Option<&User>, groups: Vec<UserGamemode>) -> Vec<UserGamemode> {
    let now: Vec<Gamemode> = groups
        .iter()
        .filter(|it| it.role.can_nominate())
        .map(|it| it.gamemode)
        .collect();
    let earlier: Vec<Gamemode> = before
        .map(|before| {
            before
                .gamemodes
                .iter()
                .filter(|it| it.role.can_nominate() || it.role == Role::Former)
                .map(|it| it.gamemode)
                .collect()
        })
        .unwrap_or_default();
    let mut gamemodes = groups;
    gamemodes.extend(
        Gamemode::ALL
            .iter()
            .filter(|gamemode| earlier.contains(gamemode) && !now.contains(gamemode))
            .map(|gamemode| UserGamemode::new(*gamemode, Role::Former)),
    );
    gamemodes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_former_roles() {
        let before = User::new(
            "1",
            "Someone",
            vec![
                UserGamemode::new(Gamemode::Osu, Role::Nominator),
                UserGamemode::new(Gamemode::Mania, Role::Former),
                UserGamemode::new(Gamemode::Taiko, Role::Mapper),
            ],
        );
        let now = vec![UserGamemode::new(Gamemode::Fruits, Role::Probation)];
        assert_eq!(
            with_former(Some(&before), now),
            vec![
                UserGamemode::new(Gamemode::Fruits, Role::Probation),
                UserGamemode::new(Gamemode::Osu, Role::Former),
                UserGamemode::new(Gamemode::Mania, Role::Former),
            ]
        );
    }

    #[test]
    fn roles_of_groups() {
        let me = Me {
            id: 5,
            username: "Five".into(),
            groups: Some(vec![
                MeGroup {
                    id: MeGroup::NAT,
                    playmodes: None,
                },
                MeGroup {
                    id: MeGroup::BN,
                    playmodes: Some(vec!["taiko".into(), "catch".into()]),
                },
                MeGroup {
                    id: 4,
                    playmodes: Some(vec!["osu".into()]),
                },
            ]),
        };
        let user = from_osu(&me);
        assert_eq!(user.osu_id, Id::from("5"));
        assert_eq!(user.gamemodes.len(), 5);
        assert_eq!(
            user.gamemodes[4],
            UserGamemode::new(Gamemode::Taiko, Role::Nominator)
        );
    }
}
