//! Keeping the beatmaps on the planner as osu! has them: syncing one, importing one that is missing, and following what
//! happens to them on osu!. The syncing parts of the Kotlin backend's `BeatmapService`.
//!
//! A sync that finds nothing new writes nothing, marks nothing and sends nothing: [`apply_sync`] keeps the order of the
//! gamemodes, and the store refuses a beatmap changed into what it is already. A new `last_updated` of osu! is news, as the
//! tables sort by it, so like the Kotlin backend it is stored and a sync in the background that found it is part of the
//! history.

use std::sync::Arc;

use jiff::Timestamp;

use super::text::{
    REASON_ICON, beatmap_embed, beatmap_title, footer_of, readable_status, short_text, status_icon,
    user_link, with_modes,
};
use super::{
    Result, ServiceError, UserService, discord_gamemodes, from_osu_gamemode, gamemode, osu_id,
    planner_id,
};
use crate::discord::{DiscordClient, EmbedColor, EmbedFooter};
use crate::model::{
    Beatmap, BeatmapEvent, BeatmapEventType, BeatmapGamemode, BeatmapNominator, BeatmapPage,
    BeatmapStatus, BeatmapsetEventType, Gamemode, Id, Time,
};
use crate::osu::model::{BeatmapSet, BeatmapsetEvent, Comment};
use crate::osu::{Clock, OsuClient, OsuWait};
use crate::store::{BeatmapEventStore, BeatmapStore};

/// Who nominated which gamemode, in the order osu! told them, the gamemodes in the order first seen
pub type Nominators = Vec<(Gamemode, Vec<Id>)>;

pub struct BeatmapSync {
    beatmaps: Arc<BeatmapStore>,
    events: Arc<BeatmapEventStore>,
    users: Arc<UserService>,
    osu: Arc<OsuClient>,
    discord: Arc<dyn DiscordClient>,
    clock: Arc<dyn Clock>,
}

pub fn time(timestamp: Timestamp) -> Time {
    Time::from_millis(timestamp.as_millisecond())
}

/// Adds a nominator of a gamemode, keeping the order first seen
fn add_nominator(nominators: &mut Nominators, gamemode: Gamemode, user_id: Id) {
    match nominators.iter_mut().find(|(it, _)| *it == gamemode) {
        Some((_, users)) => users.push(user_id),
        None => nominators.push((gamemode, vec![user_id])),
    }
}

fn nominators_of(nominators: &Nominators, gamemode: Gamemode) -> Option<&Vec<Id>> {
    nominators
        .iter()
        .find(|(it, _)| *it == gamemode)
        .map(|(_, users)| users)
}

/// A gamemode with two open spots
fn open_gamemode(gamemode: Gamemode) -> BeatmapGamemode {
    BeatmapGamemode::new(
        gamemode,
        vec![BeatmapNominator::MISSING, BeatmapNominator::MISSING],
    )
}

/// The main gamemode needs two nominations and every other gamemode needs one
pub fn has_enough_nominations(beatmap: &Beatmap) -> bool {
    let possible_main: Vec<&BeatmapGamemode> = match &beatmap.main_gamemodes {
        Some(main) => beatmap
            .gamemodes
            .iter()
            .filter(|it| main.contains(&it.gamemode))
            .collect(),
        None => beatmap.gamemodes.iter().collect(),
    };
    beatmap
        .gamemodes
        .iter()
        .all(BeatmapGamemode::has_any_nomination)
        && (possible_main.is_empty() || possible_main.iter().any(|it| it.has_all_nominations()))
}

/// The gamemodes that can be the main one, several as long as it isn't decided, `None` when there is nothing to decide on.
/// See <https://osu.ppy.sh/wiki/en/Beatmap_ranking_procedure#main-mode>
pub fn find_main_gamemodes(osu: &BeatmapSet) -> Option<Vec<Gamemode>> {
    // Not part of the documented api, so it may be missing
    let known: Vec<Gamemode> = osu
        .nominations_summary
        .as_ref()
        .and_then(|it| it.eligible_main_rulesets.as_ref())
        .into_iter()
        .flatten()
        .filter_map(|ruleset| gamemode(ruleset))
        .collect();
    if !known.is_empty() {
        return Some(known);
    }

    // The difficulties of each gamemode, in the order first seen
    let mut difficulties: Vec<(Gamemode, usize, usize)> = Vec::new();
    for beatmap in &osu.beatmaps {
        let mode = from_osu_gamemode(beatmap.mode);
        let by_host = usize::from(beatmap.user_id == osu.user_id);
        match difficulties.iter_mut().find(|(it, _, _)| *it == mode) {
            Some((_, count, host)) => {
                *count += 1;
                *host += by_host;
            }
            None => difficulties.push((mode, 1, by_host)),
        }
    }
    if difficulties.len() < 2 {
        return None;
    }

    let most = difficulties.iter().map(|it| it.1).max()?;
    difficulties.retain(|it| it.1 == most);
    let most_by_host = difficulties.iter().map(|it| it.2).max()?;
    Some(
        difficulties
            .into_iter()
            .filter(|it| it.2 == most_by_host)
            .map(|it| it.0)
            .collect(),
    )
}

/// The status osu! gives it, `None` when the status stays as it is
pub fn synced_status(beatmap: &Beatmap, osu: &BeatmapSet) -> Option<BeatmapStatus> {
    match osu.ranked {
        1 | 2 => Some(BeatmapStatus::Ranked),
        3 => Some(BeatmapStatus::Qualified),
        // Loved, which a beatmap on the planner is never going to be ranked as
        4 => Some(BeatmapStatus::Graved),
        _ if !osu.current_nominations.is_empty() => Some(BeatmapStatus::Nominated),
        // A beatmap set on reset stays that way
        _ if !beatmap
            .gamemodes
            .iter()
            .any(BeatmapGamemode::has_any_nomination) =>
        {
            None
        }
        _ if has_enough_nominations(beatmap) => Some(BeatmapStatus::Disqualified),
        _ => Some(BeatmapStatus::Reset),
    }
}

/// Keeps who is planned as far as osu! allows
fn merge_nominators(current: &[BeatmapNominator], nominated: &[Id]) -> Box<[BeatmapNominator]> {
    let first = &current[0];
    let second = &current[1];
    let new_first = &nominated[0];

    if let Some(new_second) = nominated.get(1) {
        // Both nominators are known
        vec![
            BeatmapNominator::new(new_first.clone(), true),
            BeatmapNominator::new(new_second.clone(), true),
        ]
    } else if *new_first == first.nominator_id {
        vec![
            BeatmapNominator::new(first.nominator_id.clone(), true),
            second.clone(),
        ]
    } else if *new_first == second.nominator_id {
        vec![
            first.clone(),
            BeatmapNominator::new(second.nominator_id.clone(), true),
        ]
    } else {
        // A new nominator replaces the first, as we don't know
        vec![
            BeatmapNominator::new(new_first.clone(), true),
            second.clone(),
        ]
    }
    .into()
}

/// The beatmap as osu! has it now. `now` is the ranked date when osu! doesn't give one.
pub fn apply_sync(
    beatmap: &Beatmap,
    osu: &BeatmapSet,
    nominators: &Nominators,
    now: Time,
) -> Beatmap {
    let new_status = synced_status(beatmap, osu);

    // The gamemodes on the planner, a gamemode without nominations is removed once ranked with nominations of others,
    // unless osu! still has difficulties of it: osu! doesn't know every gamemode nominated of old beatmaps
    let has_difficulties = |gamemode: Gamemode| {
        osu.beatmaps
            .iter()
            .any(|it| from_osu_gamemode(it.mode) == gamemode)
    };
    let mut gamemodes: Vec<BeatmapGamemode> = beatmap
        .gamemodes
        .iter()
        .filter_map(|mode| match nominators_of(nominators, mode.gamemode) {
            Some(nominated) => Some(BeatmapGamemode {
                nominators: merge_nominators(&mode.nominators, nominated),
                ..mode.clone()
            }),
            None if new_status == Some(BeatmapStatus::Ranked) && !nominators.is_empty() => {
                has_difficulties(mode.gamemode).then(|| mode.clone())
            }
            // Without any nominators of this gamemode its nominations were reset
            None => Some(BeatmapGamemode {
                nominators: mode
                    .nominators
                    .iter()
                    .map(|it| BeatmapNominator::new(it.nominator_id.clone(), false))
                    .collect(),
                ..mode.clone()
            }),
        })
        .collect();
    // The gamemodes osu! has nominations of that are not on the planner yet
    gamemodes.extend(
        nominators
            .iter()
            .filter(|(gamemode, _)| beatmap.gamemode(*gamemode).is_none())
            .map(|(gamemode, nominated)| {
                BeatmapGamemode::new(
                    *gamemode,
                    vec![
                        BeatmapNominator::new(nominated[0].clone(), true),
                        nominated.get(1).map_or(BeatmapNominator::MISSING, |it| {
                            BeatmapNominator::new(it.clone(), true)
                        }),
                    ],
                )
            }),
    );

    Beatmap {
        artist: osu.artist.as_str().into(),
        title: osu.title.as_str().into(),
        mapper: osu.creator.as_str().into(),
        status: new_status.unwrap_or(beatmap.status),
        gamemodes: gamemodes.into(),
        date_updated: time(osu.last_updated),
        date_ranked: (new_status == Some(BeatmapStatus::Ranked))
            .then(|| osu.ranked_date.map_or(now, time)),
        main_gamemodes: find_main_gamemodes(osu)
            .map(Vec::into_boxed_slice)
            .or_else(|| beatmap.main_gamemodes.clone()),
        ..beatmap.clone()
    }
}

/// Replaces a nominator of a gamemode, adding the gamemode with open spots when it isn't there yet. `None` when someone
/// else already replaced the old nominator, the new one already is part of the gamemode, or nothing would change.
///
/// The changed gamemode moves to the end, and a gamemode without nominators is removed when it isn't the last one. Unlike
/// the Kotlin backend, an open spot that stays open changes nothing, also not the order (quirk 3 of `docs/rust-rewrite.md`).
pub fn replace_nominator(
    beatmap: &Beatmap,
    gamemode: Gamemode,
    old: &Id,
    new: &Id,
    now: Time,
) -> Option<Beatmap> {
    // A gamemode that is about to be added only has missing nominators
    let existing = beatmap.gamemode(gamemode);
    let nominator_ids: Vec<&Id> = match existing {
        Some(mode) => mode.nominators.iter().map(|it| &it.nominator_id).collect(),
        None => vec![&Id::MISSING],
    };
    if !nominator_ids.contains(&old) || (!new.is_missing() && nominator_ids.contains(&new)) {
        return None;
    }

    let updating = existing.cloned().unwrap_or_else(|| open_gamemode(gamemode));
    // Old ranked beatmaps can have more than two nominators, only the one replaced changes
    let index = updating
        .nominators
        .iter()
        .position(|it| it.nominator_id == *old);
    let nominators: Box<[BeatmapNominator]> = updating
        .nominators
        .iter()
        .enumerate()
        .map(|(at, nominator)| {
            if Some(at) == index {
                BeatmapNominator::new(new.clone(), false)
            } else {
                nominator.clone()
            }
        })
        .collect();
    // Removed when both nominators are missing and this is not the last gamemode of the beatmap set
    let removed =
        beatmap.gamemodes.len() > 1 && nominators.iter().all(|it| it.nominator_id.is_missing());
    let changed = BeatmapGamemode {
        nominators,
        guessed: false,
        ..updating.clone()
    };
    // Removing an empty gamemode is a change, adding one only to remove it again isn't
    let same = if removed {
        existing.is_none()
    } else {
        existing == Some(&changed)
    };
    if same {
        return None;
    }

    // The updated gamemode moves to the end
    let mut gamemodes: Vec<BeatmapGamemode> = beatmap
        .gamemodes
        .iter()
        .filter(|it| **it != updating)
        .cloned()
        .collect();
    if !removed {
        gamemodes.push(changed);
    }
    Some(Beatmap {
        gamemodes: gamemodes.into(),
        date_updated: now,
        ..beatmap.clone()
    })
}

/// Keeps who is planned: their own place first, then a missing nominator, then someone who didn't nominate
fn nominate(beatmap: &Beatmap, gamemode: Gamemode, user_id: &Id) -> Beatmap {
    let nominated = BeatmapNominator::new(user_id.clone(), true);
    let Some(existing) = beatmap.gamemode(gamemode) else {
        let mut gamemodes = beatmap.gamemodes.to_vec();
        gamemodes.push(BeatmapGamemode::new(
            gamemode,
            vec![nominated, BeatmapNominator::MISSING],
        ));
        return Beatmap {
            gamemodes: gamemodes.into(),
            ..beatmap.clone()
        };
    };

    let nominators = &existing.nominators;
    let place = nominators
        .iter()
        .position(|it| it.nominator_id == *user_id)
        .or_else(|| {
            nominators
                .iter()
                .position(|it| it.nominator_id.is_missing())
        })
        .or_else(|| nominators.iter().position(|it| !it.has_nominated))
        // Out of step with osu!, replace the first like a sync does
        .unwrap_or(0);
    let updated = BeatmapGamemode {
        nominators: nominators
            .iter()
            .enumerate()
            .map(|(index, it)| {
                if index == place {
                    nominated.clone()
                } else {
                    it.clone()
                }
            })
            .collect(),
        ..existing.clone()
    };
    Beatmap {
        gamemodes: beatmap
            .gamemodes
            .iter()
            .map(|it| {
                if it.gamemode == gamemode {
                    updated.clone()
                } else {
                    it.clone()
                }
            })
            .collect(),
        ..beatmap.clone()
    }
}

fn reset_nominations(beatmap: &Beatmap, whose: impl Fn(&Id) -> bool) -> Beatmap {
    Beatmap {
        gamemodes: beatmap
            .gamemodes
            .iter()
            .map(|mode| BeatmapGamemode {
                nominators: mode
                    .nominators
                    .iter()
                    .map(|it| {
                        if whose(&it.nominator_id) {
                            BeatmapNominator::new(it.nominator_id.clone(), false)
                        } else {
                            it.clone()
                        }
                    })
                    .collect(),
                ..mode.clone()
            })
            .collect(),
        ..beatmap.clone()
    }
}

/// What an event of osu! does to a beatmap, `None` when it changes nothing
pub fn apply_event(
    beatmap: &Beatmap,
    kind: BeatmapsetEventType,
    user_id: Option<&Id>,
    gamemodes: &[Gamemode],
    at: Time,
) -> Option<Beatmap> {
    // Like a sync, a ranked beatmap is done
    if beatmap.status == BeatmapStatus::Ranked {
        return None;
    }

    let changed = match kind {
        BeatmapsetEventType::Nominate => {
            let mut nominated = beatmap.clone();
            for gamemode in gamemodes {
                nominated = nominate(&nominated, *gamemode, user_id?);
            }
            Beatmap {
                status: BeatmapStatus::Nominated,
                ..nominated
            }
        }
        BeatmapsetEventType::Qualify => Beatmap {
            status: BeatmapStatus::Qualified,
            ..beatmap.clone()
        },
        BeatmapsetEventType::Rank => {
            // Like a sync, a gamemode without nominations was removed from the beatmap set
            let nominated: Vec<BeatmapGamemode> = beatmap
                .gamemodes
                .iter()
                .filter(|it| it.has_any_nomination())
                .cloned()
                .collect();
            Beatmap {
                status: BeatmapStatus::Ranked,
                date_ranked: Some(at),
                gamemodes: if nominated.is_empty() {
                    beatmap.gamemodes.clone()
                } else {
                    nominated.into()
                },
                ..beatmap.clone()
            }
        }
        BeatmapsetEventType::NominationReset => Beatmap {
            status: BeatmapStatus::Reset,
            ..reset_nominations(beatmap, |_| true)
        },
        BeatmapsetEventType::Disqualify => Beatmap {
            status: BeatmapStatus::Disqualified,
            ..reset_nominations(beatmap, |_| true)
        },
        BeatmapsetEventType::NominationResetReceived => {
            reset_nominations(beatmap, |id| Some(id) == user_id)
        }
    };

    (changed != *beatmap).then_some(Beatmap {
        date_updated: at,
        ..changed
    })
}

impl BeatmapSync {
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        events: Arc<BeatmapEventStore>,
        users: Arc<UserService>,
        osu: Arc<OsuClient>,
        discord: Arc<dyn DiscordClient>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        BeatmapSync {
            beatmaps,
            events,
            users,
            osu,
            discord,
            clock,
        }
    }

    fn now(&self) -> Time {
        time(self.clock.now())
    }

    pub fn find_beatmap(&self, osu_id: &Id) -> Option<Arc<Beatmap>> {
        self.beatmaps.find_by_id(osu_id)
    }

    /// The ids of the beatmaps in progress with one of these statuses, or of all of them when there are none
    pub fn find_pending_ids(&self, statuses: &[BeatmapStatus]) -> Vec<Id> {
        let wanted: Vec<BeatmapStatus> = if statuses.is_empty() {
            BeatmapPage::Pending.statuses().collect()
        } else {
            statuses.to_vec()
        };
        self.beatmaps
            .find_all(|it| wanted.contains(&it.status))
            .into_iter()
            .map(|it| it.osu_id.clone())
            .collect()
    }

    /// Syncs a beatmap right away, with the osu! token of whoever asked for it. Returns the beatmap as it is now, `None`
    /// when it is not on the planner. Fails when osu! gave no clear answer in time.
    pub async fn sync_beatmap_now(
        &self,
        token: &str,
        osu_id: &Id,
        by: &Id,
    ) -> Result<Option<Arc<Beatmap>>> {
        let Some(beatmap) = self.find_beatmap(osu_id) else {
            return Ok(None);
        };
        self.sync_beatmap(token, &beatmap, OsuWait::Request, Some(by))
            .await?;
        Ok(self.find_beatmap(osu_id))
    }

    /// Syncs a beatmap with osu!. `by` is who asked for it, `None` for a sync in the background. Fails when osu! gave no clear
    /// answer about the beatmap or one of its nominators.
    pub async fn sync_beatmap(
        &self,
        token: &str,
        beatmap: &Beatmap,
        wait: OsuWait,
        by: Option<&Id>,
    ) -> Result<()> {
        // Don't sync a beatmap if it is already marked as ranked
        if beatmap.status == BeatmapStatus::Ranked {
            return Ok(());
        }

        let osu = match osu_id(&beatmap.osu_id) {
            Some(id) => self.osu.find_beatmap_with_id(token, id, wait).await?,
            None => None,
        };
        let Some(osu) = osu else {
            tracing::warn!(
                "Could not find beatmap when requesting osu api (osuId: {})",
                beatmap.osu_id
            );
            return Ok(());
        };

        let nominators = self
            .find_nominators(token, &osu, &beatmap.osu_id, wait)
            .await?;

        // Asking osu! took a while, so use what is stored by now. A new time of osu!'s last change counts, the mapper updated
        // the beatmap.
        let now = self.now();
        let mut before = None;
        let changed = self
            .beatmaps
            .modify_exactly(&beatmap.osu_id, |current| {
                before = Some(current.clone());
                Some(apply_sync(current, &osu, &nominators, now))
            })
            .await?;
        if let Some(before) = before {
            self.record_sync(&before, changed.as_deref(), by, now)
                .await?;
        }
        Ok(())
    }

    /// A sync in the background is only part of the history when it changed something. `after` is `None` when nothing
    /// changed.
    async fn record_sync(
        &self,
        before: &Beatmap,
        after: Option<&Beatmap>,
        by: Option<&Id>,
        now: Time,
    ) -> Result<()> {
        if by.is_none() && after.is_none() {
            return Ok(());
        }
        let status = after
            .map(|it| it.status)
            .filter(|status| *status != before.status);
        self.events
            .insert(&BeatmapEvent {
                user_id: by.cloned(),
                status,
                ..BeatmapEvent::new(before.osu_id.clone(), BeatmapEventType::Synced, now)
            })
            .await?;
        Ok(())
    }

    /// Who nominated which gamemode, asking osu! about the nominators the planner doesn't know yet
    async fn find_nominators(
        &self,
        token: &str,
        osu: &BeatmapSet,
        osu_id: &Id,
        wait: OsuWait,
    ) -> Result<Nominators> {
        let mut nominators = Nominators::new();
        for nomination in &osu.current_nominations {
            let user_id = planner_id(nomination.user_id);
            let user = match self.users.find_user_by_id(&user_id) {
                Some(user) => user,
                None => self
                    .users
                    .force_find_user_by_id(token, &user_id, true, wait)
                    .await?
                    // Leaving out a nominator would reset their nomination
                    .ok_or_else(|| {
                        ServiceError::unavailable(format!(
                            "Nominator {user_id} of beatmap {osu_id} could not be found"
                        ))
                    })?,
            };
            for ruleset in nomination.rulesets.iter().flatten() {
                if let Some(gamemode) = find_gamemode(ruleset, osu_id) {
                    add_nominator(&mut nominators, gamemode, user.osu_id.clone());
                }
            }
        }
        Ok(nominators)
    }

    /// Adds a beatmap that was nominated on osu! without being on the planner, the way a sync would show it. Nobody waits
    /// for it, and it is only logged, as an import adds many at once.
    ///
    /// `nominated` is who nominated which gamemode on osu!, oldest first, for when osu! no longer has their nominations.
    /// Returns the added beatmap, `None` when it is on the planner already, or osu! doesn't have it in progress or ranked.
    /// Fails when osu! gave no clear answer about the beatmap or one of its nominators.
    pub async fn import_beatmap(
        &self,
        token: &str,
        osu_id: &Id,
        nominated: &Nominators,
    ) -> Result<Option<Arc<Beatmap>>> {
        if self.find_beatmap(osu_id).is_some() {
            return Ok(None);
        }
        let Some(number) = super::osu_id(osu_id) else {
            return Ok(None);
        };
        let Some(osu) = self
            .osu
            .find_beatmap_with_id(token, number, OsuWait::Background)
            .await?
        else {
            return Ok(None);
        };

        // Moved back to work in progress, graveyarded or loved, which is not for the planner
        if osu.ranked < 0 || osu.ranked == 4 {
            return Ok(None);
        }

        // Looked up beforehand, so only logged
        for nomination in &osu.current_nominations {
            self.users
                .find_known_user(token, &planner_id(nomination.user_id), osu_id)
                .await?;
        }
        let nominators = self
            .find_nominators(token, &osu, osu_id, OsuWait::Background)
            .await?;
        let mut earlier = Vec::new();
        for (gamemode, user_ids) in nominated {
            // Only the newest two can still be part of it
            let mut distinct: Vec<&Id> = Vec::new();
            for user_id in user_ids {
                if !distinct.contains(&user_id) {
                    distinct.push(user_id);
                }
            }
            let newest = &distinct[distinct.len().saturating_sub(2)..];
            let mut known = Vec::new();
            for user_id in newest {
                let user = self.users.find_known_user(token, user_id, osu_id).await?;
                known.push(BeatmapNominator::new(user.osu_id.clone(), false));
            }
            if !known.is_empty() {
                known.push(BeatmapNominator::MISSING);
                known.truncate(2);
                earlier.push(BeatmapGamemode::new(*gamemode, known));
            }
        }

        if earlier.is_empty() && nominators.is_empty() {
            return Ok(None);
        }

        let mapper_id = planner_id(osu.user_id);
        let mapper = self.users.find_user_by_id(&mapper_id);
        if mapper.is_none_or(|it| it.restricted == Some(true)) {
            // Without a clear answer of osu!, the beatmap is shown with the mapper name osu! gave
            self.users
                .force_find_user_by_id(token, &mapper_id, false, OsuWait::Background)
                .await?;
        }

        let now = self.now();
        // Nominations osu! no longer has were reset, which the sync keeps unless osu! knows better
        let before = Beatmap {
            osu_id: osu_id.clone(),
            artist: osu.artist.as_str().into(),
            title: osu.title.as_str().into(),
            note: "".into(),
            mapper: osu.creator.as_str().into(),
            mapper_id,
            status: BeatmapStatus::Reset,
            gamemodes: earlier.into(),
            date_added: now,
            date_updated: now,
            date_ranked: None,
            main_gamemodes: None,
        };
        let beatmap = apply_sync(&before, &osu, &nominators, now);

        // Asking osu! takes a while, someone may have added it in the meantime
        if self
            .beatmaps
            .insert_if_missing(beatmap.clone())
            .await?
            .is_some()
        {
            return Ok(None);
        }

        self.events
            .insert(&BeatmapEvent {
                gamemodes: beatmap.gamemodes.iter().map(|it| it.gamemode).collect(),
                status: Some(beatmap.status),
                ..BeatmapEvent::new(osu_id.clone(), BeatmapEventType::Added, now)
            })
            .await?;
        tracing::info!(
            "[IMPORT] Added {} from osu!, {} (osuId = {osu_id})",
            beatmap_title(&beatmap),
            beatmap.status
        );
        Ok(self.find_beatmap(osu_id))
    }

    /// Follows what happened on osu!, the same way a sync sees it afterwards. Only for beatmaps on the planner.
    ///
    /// Returns the changed beatmap, `None` when it isn't on the planner or nothing changed. Fails when the nominator is
    /// unknown and osu! gave no clear answer about them, to try again later.
    pub async fn apply_osu_event(
        &self,
        token: &str,
        event: &BeatmapsetEvent,
    ) -> Result<Option<Arc<Beatmap>>> {
        let Some(kind) = BeatmapsetEventType::from_osu_name(&event.event_type) else {
            return Ok(None);
        };
        let Some(osu_id) = event.beatmapset.as_ref().map(|it| planner_id(it.id)) else {
            return Ok(None);
        };
        if self.find_beatmap(&osu_id).is_none() {
            return Ok(None);
        }

        let user_id = event.user_id.map(planner_id);
        let gamemodes: Vec<Gamemode> = event
            .comment
            .as_ref()
            .and_then(|it| it.modes.as_ref())
            .into_iter()
            .flatten()
            .filter_map(|mode| find_gamemode(mode, &osu_id))
            .collect();

        if let (BeatmapsetEventType::Nominate, Some(user_id)) = (kind, &user_id) {
            // Like a sync, so the planner can show who nominated
            let known = match self.users.find_user_by_id(user_id) {
                Some(user) => Some(user),
                None => {
                    self.users
                        .force_find_user_by_id(token, user_id, true, OsuWait::Background)
                        .await?
                }
            };
            if known.is_none() {
                return Err(ServiceError::unavailable(format!(
                    "Nominator {user_id} is unknown and osu! gave no clear answer (osuId: {osu_id})"
                )));
            }
        }

        let at = time(event.created_at);
        let Some(changed) = self
            .beatmaps
            .modify(&osu_id, |current| {
                apply_event(current, kind, user_id.as_ref(), &gamemodes, at)
            })
            .await?
        else {
            return Ok(None);
        };

        tracing::info!(
            "[OSU] {} by {} {gamemodes:?}, now {} (beatmap = {osu_id}, event = {})",
            kind.osu_name(),
            user_id
                .as_ref()
                .map_or_else(|| "osu!".to_owned(), Id::to_string),
            changed.status,
            event.id
        );
        self.log_osu_event(
            &changed,
            kind,
            user_id.as_ref(),
            &gamemodes,
            event.comment.as_ref(),
            at,
        )
        .await?;
        Ok(Some(changed))
    }

    async fn log_osu_event(
        &self,
        beatmap: &Beatmap,
        kind: BeatmapsetEventType,
        user_id: Option<&Id>,
        gamemodes: &[Gamemode],
        comment: Option<&Comment>,
        at: Time,
    ) -> Result<()> {
        // Already told by the reset or disqualification itself
        if kind == BeatmapsetEventType::NominationResetReceived {
            return Ok(());
        }

        self.events
            .insert(&BeatmapEvent {
                user_id: user_id.cloned(),
                gamemodes: gamemodes.to_vec(),
                status: Some(beatmap.status),
                osu_event: Some(kind),
                ..BeatmapEvent::new(beatmap.osu_id.clone(), BeatmapEventType::StatusChanged, at)
            })
            .await?;

        let user = user_id.and_then(|it| self.users.find_user_by_id(it));
        let color = match beatmap.status {
            BeatmapStatus::Ranked => EmbedColor::Green,
            BeatmapStatus::Disqualified | BeatmapStatus::Reset => EmbedColor::Orange,
            _ => EmbedColor::Blue,
        };
        let icons = self.discord.icons();
        // A nomination ends with the gamemodes it is for
        let change = with_modes(
            &format!(
                "{} Status: {}",
                status_icon(beatmap.status),
                readable_status(beatmap.status)
            ),
            &icons,
            gamemodes.iter().copied(),
        );
        let reason = match (kind, &user) {
            (
                BeatmapsetEventType::Disqualify | BeatmapsetEventType::NominationReset,
                Some(user),
            ) => reason_line(user, &beatmap.osu_id, comment),
            _ => None,
        };
        // Whoever did it on osu!, or osu! itself
        let footer = footer_of(user.as_deref()).unwrap_or_else(EmbedFooter::osu);
        let lines = [Some(change), reason];
        self.discord.send_embed(
            beatmap_embed(
                beatmap,
                color,
                Some(footer),
                &icons,
                lines.into_iter().flatten(),
            ),
            true,
            &discord_gamemodes(beatmap.gamemodes.iter().map(|it| it.gamemode)),
        );
        Ok(())
    }
}

/// Who disqualified or reset a beatmap and why: the reason of an old event, or a link to the discussion of a newer one,
/// whose comment only names it. `None` when osu! told neither.
fn reason_line(
    user: &crate::model::User,
    beatmap_id: &Id,
    comment: Option<&Comment>,
) -> Option<String> {
    let comment = comment?;
    let why = match (&comment.reason, comment.beatmap_discussion_id) {
        (Some(reason), _) if !reason.trim().is_empty() => short_text(reason),
        (_, Some(discussion)) => format!(
            "[see the discussion](https://osu.ppy.sh/beatmapsets/{beatmap_id}/discussion/-/generalAll#/{discussion})"
        ),
        _ => return None,
    };
    Some(format!("{REASON_ICON} {}: {why}", user_link(user)))
}

/// A gamemode osu! added later is left out, the planner can't show it
fn find_gamemode(ruleset: &str, osu_id: &Id) -> Option<Gamemode> {
    let found = gamemode(ruleset);
    if found.is_none() {
        tracing::warn!("Unknown gamemode {ruleset} nominated (osuId: {osu_id})");
    }
    found
}
