//! Who the planner knows and what they are in each gamemode, the Kotlin backend's `UserService` and the user parts of
//! `RoleUtil`

use std::collections::HashMap;
use std::sync::Arc;

use super::text::{
    ADDED_ICON, CHANGED_ROLE_ICON, NEW_USER_ICON, REMOVED_ICON, RESTRICTED_USER_ICON, user_link,
    with_modes,
};
use super::{Result, ServiceError, gamemode, osu_id, planner_id};
use crate::discord::{DiscordClient, Embed, EmbedColor, EmbedFooter, EmbedThumbnail};
use crate::model::{Beatmap, BeatmapStatus, Gamemode, Id, Role, User, UserGamemode};
use crate::osu::model::{GroupEvent, GroupEventType, Me, MeGroup};
use crate::osu::{OsuClient, OsuWait, USERS_PER_CALL};
use crate::store::UserStore;

pub struct UserService {
    users: Arc<UserStore>,
    osu: Arc<OsuClient>,
    discord: Arc<dyn DiscordClient>,
}

/// The highest of these roles, Mapper without any (Kotlin's `getHighestRole`). Decides what someone may do.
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

/// The gamemodes of a group, all of them for a NAT member without any. One osu! added later is left out.
fn group_gamemodes(group: &MeGroup) -> Vec<Gamemode> {
    let playmodes = group.playmodes.as_deref().unwrap_or_default();
    if group.id == MeGroup::NAT && playmodes.is_empty() {
        return Gamemode::ALL.to_vec();
    }
    playmodes
        .iter()
        .filter_map(|mode| gamemode(&mode.to_lowercase()))
        .collect()
}

/// A user of osu! with the roles of the groups that can nominate
pub fn from_osu(user: &Me) -> User {
    let gamemodes: Vec<UserGamemode> = user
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
    User::new(planner_id(user.id), &user.username, gamemodes)
}

/// The name of a restricted user osu! never told the planner the name of
pub const RESTRICTED_NAME: &str = "RESTRICTED";

fn restricted(osu_id: &Id) -> User {
    User {
        restricted: Some(true),
        ..User::new(osu_id.clone(), RESTRICTED_NAME, Vec::new())
    }
}

/// Nominated in a gamemode, now or before
fn has_nominated(role: Role) -> bool {
    role.can_nominate() || role == Role::Former
}

/// The roles of the groups someone is in now, and Former in each gamemode they nominated in before without a role in it
/// now: of a group they left, or Former already
pub fn with_former(before: Option<&User>, groups: Vec<UserGamemode>) -> Vec<UserGamemode> {
    let now: Vec<Gamemode> = groups
        .iter()
        .filter(|it| it.role.can_nominate())
        .map(|it| it.gamemode)
        .collect();
    let earlier: Vec<Gamemode> = before
        .map(|user| {
            user.gamemodes
                .iter()
                .filter(|it| has_nominated(it.role))
                .map(|it| it.gamemode)
                .collect()
        })
        .unwrap_or_default();

    let mut gamemodes = groups;
    gamemodes.extend(
        Gamemode::ALL
            .iter()
            .filter(|it| earlier.contains(it) && !now.contains(it))
            .map(|it| UserGamemode::new(*it, Role::Former)),
    );
    gamemodes
}

/// Without doubles, in the order first seen, like Kotlin's `LinkedHashSet`
fn push_new(into: &mut Vec<Gamemode>, gamemodes: impl IntoIterator<Item = Gamemode>) {
    for gamemode in gamemodes {
        if !into.contains(&gamemode) {
            into.push(gamemode);
        }
    }
}

fn minus(from: &[Gamemode], without: &[Gamemode]) -> Vec<Gamemode> {
    from.iter()
        .filter(|it| !without.contains(it))
        .copied()
        .collect()
}

/// The order of the gamemodes doesn't matter
fn in_order(user: &User) -> User {
    let mut gamemodes = user.gamemodes.to_vec();
    gamemodes.sort_by_key(|it| (it.role, it.gamemode));
    User {
        gamemodes: gamemodes.into(),
        ..user.clone()
    }
}

impl UserService {
    pub fn new(
        users: Arc<UserStore>,
        osu: Arc<OsuClient>,
        discord: Arc<dyn DiscordClient>,
    ) -> Self {
        UserService {
            users,
            osu,
            discord,
        }
    }

    pub fn store(&self) -> &Arc<UserStore> {
        &self.users
    }

    /// Someone the planner knows. The missing user ("0") is always known, as "None".
    pub fn find_user_by_id(&self, osu_id: &Id) -> Option<Arc<User>> {
        if osu_id.is_missing() {
            return Some(Arc::new(User::new(Id::MISSING, "None", Vec::new())));
        }
        self.users.find_user(osu_id)
    }

    /// Finds a user on osu! and saves them. `Ok(None)`, leaving what is known about them as it is, when osu! gave no clear
    /// answer. Someone osu! doesn't know is saved as restricted.
    ///
    /// `log_to_discord` false only logs it here, like for a login or every user of a user sync. `wait` is how long to wait
    /// for osu!, which gives no clear answer after that.
    pub async fn force_find_user_by_id(
        &self,
        token: &str,
        osu_id: &Id,
        log_to_discord: bool,
        wait: OsuWait,
    ) -> Result<Option<Arc<User>>> {
        let found = match super::osu_id(osu_id) {
            Some(id) => match self.osu.find_user_with_id(token, id, wait).await {
                Ok(found) => found,
                Err(error) => {
                    tracing::error!("Unable to update user (osuId = {osu_id}): {error}");
                    return Ok(None);
                }
            },
            // Not a number, which osu! doesn't know
            None => None,
        };

        // What happened, then the user, found on osu!
        let message = |color, line: String, user: &User| {
            Embed::new(color)
                .lines([line, format!("**{}**", user_link(user))])
                .thumbnail(EmbedThumbnail::avatar(osu_id))
                .footer(EmbedFooter::osu())
        };
        let Some(found) = found else {
            // Only when the user is restricted or the id is not valid
            let user = self.save_from_osu(restricted(osu_id)).await?;
            tracing::info!("[CREATE] Added restricted user (osuId = {osu_id})");
            if log_to_discord {
                self.discord.send_embed(
                    message(
                        EmbedColor::Orange,
                        format!("{RESTRICTED_USER_ICON} Not found on osu!, saved as restricted"),
                        &user,
                    ),
                    true,
                    &[],
                );
            }
            return Ok(Some(user));
        };

        let user = self.save_from_osu(from_osu(&found)).await?;
        if !log_to_discord {
            tracing::debug!("[CREATE] Added user {} (osuId = {osu_id})", user.username);
            return Ok(Some(user));
        }

        tracing::info!("[CREATE] Added user {} (osuId = {osu_id})", user.username);
        self.discord.send_embed(
            message(
                EmbedColor::Blue,
                format!("{NEW_USER_ICON} New user, found on osu!"),
                &user,
            ),
            true,
            &[],
        );
        Ok(Some(user))
    }

    /// Looks up many users at once, quietly, like the nominators of the ranked history. Whoever osu! leaves out is
    /// restricted, or an id it doesn't know.
    ///
    /// Returns the users found or marked as restricted, nothing when osu! gave no clear answer. Asks osu! about
    /// [`USERS_PER_CALL`] at a time, where the Kotlin backend refused more.
    pub async fn force_find_users_by_ids(
        &self,
        token: &str,
        osu_ids: &[Id],
    ) -> Result<Vec<Arc<User>>> {
        let mut found: HashMap<Id, Me> = HashMap::new();
        let numbers: Vec<u32> = osu_ids.iter().filter_map(osu_id).collect();
        for batch in numbers.chunks(USERS_PER_CALL) {
            match self.osu.find_users_with_ids(token, batch).await {
                Ok(users) => found.extend(users.into_iter().map(|it| (planner_id(it.id), it))),
                Err(error) => {
                    tracing::error!("Unable to look up {} users: {error}", osu_ids.len());
                    return Ok(Vec::new());
                }
            }
        }

        let mut users = Vec::with_capacity(osu_ids.len());
        for osu_id in osu_ids {
            let user = match found.get(osu_id) {
                Some(user) => from_osu(user),
                None => {
                    tracing::info!("[CREATE] Added restricted user (osuId = {osu_id})");
                    restricted(osu_id)
                }
            };
            users.push(self.save_from_osu(user).await?);
        }
        Ok(users)
    }

    /// osu! knows nothing about the modes someone chose themselves, which they may have changed while osu! was asked, nor
    /// about who nominated before. Saving someone as they are writes nothing.
    async fn save_from_osu(&self, user: User) -> Result<Arc<User>> {
        let osu_id = user.osu_id.clone();
        let saved = self
            .users
            .modify_user(&osu_id, |current| {
                // osu! doesn't tell the name of a restricted user, the one known before stays, like one the NAT gave
                let username = match current {
                    Some(known) if user.restricted == Some(true) => known.username.clone(),
                    _ => user.username.clone(),
                };
                Some(User {
                    interests: current.and_then(|it| it.interests.clone()),
                    gamemodes: with_former(current, user.gamemodes.to_vec()).into(),
                    username,
                    ..user
                })
            })
            .await?;
        Ok(saved.expect("a user that is changed is saved"))
    }

    /// Everyone osu! doesn't show, by name, the ones without a known name first
    pub fn find_restricted(&self) -> Vec<Arc<User>> {
        let mut users: Vec<Arc<User>> = self
            .users
            .all_users()
            .into_iter()
            .filter(|it| it.restricted == Some(true) && !it.osu_id.is_missing())
            .collect();
        users.sort_by_key(|it| (&*it.username != RESTRICTED_NAME, it.username.to_lowercase()));
        users
    }

    /// Gives a restricted user the name they had, which osu! no longer tells. `None` when they aren't a restricted user.
    pub async fn name_restricted(&self, osu_id: &Id, username: &str) -> Result<Option<Arc<User>>> {
        let Some(current) = self.users.find_user(osu_id) else {
            return Ok(None);
        };
        if current.restricted != Some(true) {
            return Ok(None);
        }
        let saved = self
            .users
            .save_user(User {
                username: username.into(),
                ..(*current).clone()
            })
            .await?;
        tracing::info!("Named restricted user {osu_id} {username}");
        Ok(Some(saved))
    }

    /// Gives Former to everyone who nominated a ranked beatmap in a gamemode they have no role in now, like after importing
    /// the ranked history. Returns how many users changed.
    pub async fn mark_former_nominators<'a>(
        &self,
        beatmaps: impl IntoIterator<Item = &'a Beatmap>,
    ) -> Result<usize> {
        // By user, in the order first seen
        let mut order: Vec<Id> = Vec::new();
        let mut nominated: HashMap<Id, Vec<Gamemode>> = HashMap::new();
        for beatmap in beatmaps {
            if beatmap.status != BeatmapStatus::Ranked {
                continue;
            }
            for mode in &beatmap.gamemodes {
                for nominator in &mode.nominators {
                    if nominator.nominator_id.is_missing() {
                        continue;
                    }
                    let modes = nominated
                        .entry(nominator.nominator_id.clone())
                        .or_insert_with(|| {
                            order.push(nominator.nominator_id.clone());
                            Vec::new()
                        });
                    modes.push(mode.gamemode);
                }
            }
        }

        let changed: Vec<User> = order
            .iter()
            .filter_map(|user_id| {
                let user = self.users.find_user(user_id)?;
                let modes = &nominated[user_id];
                let known: Vec<Gamemode> = user
                    .gamemodes
                    .iter()
                    .filter(|it| has_nominated(it.role))
                    .map(|it| it.gamemode)
                    .collect();
                let added: Vec<UserGamemode> = Gamemode::ALL
                    .iter()
                    .filter(|it| modes.contains(it) && !known.contains(it))
                    .map(|it| UserGamemode::new(*it, Role::Former))
                    .collect();
                (!added.is_empty()).then(|| {
                    let mut gamemodes = user.gamemodes.to_vec();
                    gamemodes.extend(added);
                    User {
                        gamemodes: gamemodes.into(),
                        ..(*user).clone()
                    }
                })
            })
            .collect();
        let count = changed.len();

        // Only who is in a group now is shown by the planner, the thousands of others don't wake whoever waits for it
        let (shown, others): (Vec<User>, Vec<User>) = changed
            .into_iter()
            .partition(|user| user.gamemodes.iter().any(|it| it.role.can_nominate()));
        self.users.save_all(shown, true).await?;
        self.users.save_all(others, false).await?;
        tracing::info!(
            "Marked {count} users as former nominators of the gamemodes they nominated ranked beatmaps of"
        );
        Ok(count)
    }

    /// Everyone who nominated before in a gamemode they have no role in now, by name. `gamemode` only those who nominated
    /// that one, `None` for all of them, thousands after the ranked history.
    pub fn find_former_nominators(&self, gamemode: Option<Gamemode>) -> Vec<Arc<User>> {
        let mut users: Vec<Arc<User>> = self
            .users
            .all_users()
            .into_iter()
            .filter(|user| {
                user.gamemodes.iter().any(|it| {
                    it.role == Role::Former && gamemode.is_none_or(|wanted| it.gamemode == wanted)
                })
            })
            .collect();
        users.sort_by_cached_key(|user| (user.username.to_lowercase(), user.osu_id.clone()));
        users
    }

    /// Follows someone joining or leaving a group on osu!, or changing their gamemodes in it, the same way a user sync sees
    /// it afterwards. Returns the changed user, `None` when nothing changed.
    pub async fn apply_group_event(&self, event: &GroupEvent) -> Result<Option<Arc<User>>> {
        let Some(kind) = event.kind() else {
            return Ok(None);
        };
        let Some(user_id) = event.user_id.map(planner_id) else {
            return Ok(None);
        };
        if !MeGroup::SUPPORTED_GROUPS.contains(&event.group_id) {
            return Ok(None);
        }

        let role = Role::from_osu_id(&event.group_id.to_string());
        let modes: Vec<Gamemode> = event
            .playmodes
            .iter()
            .flatten()
            .filter_map(|mode| gamemode(mode))
            .collect();
        let known = self.find_user_by_id(&user_id);
        let current = known.as_deref().cloned().unwrap_or_else(|| {
            User::new(
                user_id.clone(),
                event.user_name.as_deref().unwrap_or("Unknown"),
                Vec::new(),
            )
        });
        let mut before = Vec::new();
        push_new(
            &mut before,
            current
                .gamemodes
                .iter()
                .filter(|it| it.role == role)
                .map(|it| it.gamemode),
        );
        let in_group = match kind {
            GroupEventType::UserAdd => {
                let mut added = Vec::new();
                push_new(&mut added, modes.iter().copied());
                added
            }
            GroupEventType::UserRemove => Vec::new(),
            GroupEventType::UserAddPlaymodes => {
                let mut added = before.clone();
                push_new(&mut added, modes.iter().copied());
                added
            }
            GroupEventType::UserRemovePlaymodes => minus(&before, &modes),
        };
        let is_member = kind != GroupEventType::UserRemove;
        // NAT members without a gamemode have access to all of them
        let after = if role == Role::NominationAssessment && is_member && in_group.is_empty() {
            Gamemode::ALL.to_vec()
        } else {
            in_group
        };

        // Nothing to remember about someone unknown who isn't in the group
        if known.is_none() && after.is_empty() {
            return Ok(None);
        }

        // Like a user sync, only the roles of groups remain, and Former where someone no longer has a role
        let mut groups: Vec<UserGamemode> = current
            .gamemodes
            .iter()
            .filter(|it| it.role != role && it.role.can_nominate())
            .copied()
            .collect();
        groups.extend(
            Gamemode::ALL
                .iter()
                .filter(|it| after.contains(it))
                .map(|it| UserGamemode::new(*it, role)),
        );
        let updated = User {
            username: event
                .user_name
                .as_deref()
                .map_or_else(|| current.username.clone(), Into::into),
            gamemodes: with_former(Some(&current), groups).into(),
            // Someone in a group can't be restricted
            restricted: if is_member { None } else { current.restricted },
            ..current.clone()
        };

        if known.as_deref().map(in_order) == Some(in_order(&updated)) {
            return Ok(None);
        }

        let saved = self.users.save_user(updated).await?;
        self.log_group_change(
            &saved,
            event,
            &minus(&after, &before),
            &minus(&before, &after),
        );
        Ok(Some(saved))
    }

    fn log_group_change(
        &self,
        user: &User,
        event: &GroupEvent,
        added: &[Gamemode],
        removed: &[Gamemode],
    ) {
        let group = event
            .group_name
            .clone()
            .unwrap_or_else(|| event.group_id.to_string());
        // A line for each change, ending with the gamemodes, then the user
        let icons = self.discord.icons();
        let mut changes = Vec::new();
        if !added.is_empty() {
            changes.push(with_modes(
                &format!("{ADDED_ICON} Joined {group}"),
                &icons,
                added.iter().copied(),
            ));
        }
        if !removed.is_empty() {
            changes.push(with_modes(
                &format!("{REMOVED_ICON} Left {group}"),
                &icons,
                removed.iter().copied(),
            ));
        }
        if changes.is_empty() {
            changes.push(format!("{CHANGED_ROLE_ICON} Updated in {group}"));
        }
        let logged: Vec<String> = [(added, "added"), (removed, "removed")]
            .into_iter()
            .filter(|(modes, _)| !modes.is_empty())
            .map(|(modes, what)| format!("{what} {modes:?}"))
            .collect();

        tracing::info!(
            "[OSU] {} {} in {group}: {} (osuId = {}, event = {} at {})",
            event.event_type,
            user.username,
            logged.join(", "),
            user.osu_id,
            event.id,
            event.created_at
        );
        // Like the nominators: joined green, left red, both orange
        let color = match (added.is_empty(), removed.is_empty()) {
            (_, true) => EmbedColor::Green,
            (true, false) => EmbedColor::Red,
            (false, false) => EmbedColor::Orange,
        };
        changes.push(format!("**{}**", user_link(user)));
        self.discord.send_embed(
            Embed::new(color)
                .lines(changes)
                .thumbnail(EmbedThumbnail::avatar(&user.osu_id))
                .footer(EmbedFooter::osu()),
            true,
            &[],
        );
    }

    /// Saves the modes a user is interested in, `None` when the user is not known. These only decide what the website shows
    /// them, their roles decide what they may do.
    pub async fn save_interests(
        &self,
        osu_id: &Id,
        interests: &[Gamemode],
    ) -> Result<Option<Arc<User>>> {
        let chosen: Vec<Gamemode> = Gamemode::ALL
            .iter()
            .filter(|it| interests.contains(it))
            .copied()
            .collect();
        let chosen = (!chosen.is_empty()).then(|| chosen.into_boxed_slice());
        Ok(self
            .users
            .modify_user(osu_id, |current| {
                current.map(|user| User {
                    interests: chosen,
                    ..user.clone()
                })
            })
            .await?)
    }

    /// Everyone the planner has in the BN, probationary BN or NAT
    pub fn find_users_in_groups(&self) -> Vec<Arc<User>> {
        self.users
            .all_users()
            .into_iter()
            .filter(|user| user.gamemodes.iter().any(|it| it.role.can_nominate()))
            .collect()
    }

    /// Someone the planner knows, or osu! when not, quietly. An error when osu! gave no clear answer.
    pub(crate) async fn find_known_user(
        &self,
        token: &str,
        user_id: &Id,
        beatmap_id: &Id,
    ) -> Result<Arc<User>> {
        if let Some(user) = self.find_user_by_id(user_id) {
            return Ok(user);
        }
        self.force_find_user_by_id(token, user_id, false, OsuWait::Background)
            .await?
            .ok_or_else(|| {
                ServiceError::unavailable(format!(
                    "Nominator {user_id} of beatmap {beatmap_id} could not be found"
                ))
            })
    }
}
