//! Changing the beatmaps on the planner: adding, deleting, the note, the status and the nominators. The changing parts of the
//! Kotlin backend's `BeatmapService`, with the history they record and the Discord messages they send. Syncing is
//! [`BeatmapSync`]'s.
//!
//! A change that changes nothing does nothing (quirk 3 of `docs/rust-rewrite.md`): it writes nothing, records no event, wakes
//! no planner and sends no message. The Kotlin backend still did all of that for a nominator changed from nobody to nobody.

use std::sync::Arc;

use super::beatmap_sync::{find_main_gamemodes, replace_nominator, time};
use super::text::{
    ADDED_BEATMAP_ICON, ADDED_ICON, DELETED_BEATMAP_ICON, NOTE_ICON, REMOVED_ICON, REPLACED_ICON,
    beatmap_embed, footer_of, readable_status, relative_time, short_text, status_icon, user_link,
    with_modes,
};
use super::{BeatmapSync, Result, UserService, discord_gamemodes, osu_id, planner_id};
use crate::discord::{DiscordClient, EmbedColor, ModeIcons};
use crate::model::{
    Beatmap, BeatmapEvent, BeatmapEventType, BeatmapGamemode, BeatmapNominator, BeatmapStatus,
    Gamemode, Id, NewBeatmap, Time, User,
};
use crate::osu::{Clock, OsuClient, OsuWait};
use crate::store::{BeatmapEventStore, BeatmapStore};

/// How adding a beatmap went
#[derive(Debug, Clone, PartialEq)]
pub enum AddResult {
    Added(Arc<Beatmap>),
    AlreadyOnPlanner,
    UnknownToOsu,
}

/// How changing a nominator went
#[derive(Debug, Clone, PartialEq)]
pub enum NominatorChange {
    /// Changed, as it is now
    Changed(Arc<Beatmap>),
    /// It already was that way, so nothing changed (like an open spot that stays open)
    Unchanged(Arc<Beatmap>),
    /// Someone else already replaced the old nominator, or the new one already is part of the gamemode
    Conflict,
    NotOnPlanner,
}

impl NominatorChange {
    /// The beatmap as it is now, `None` when it wasn't changed for a conflict or isn't on the planner
    pub fn beatmap(&self) -> Option<&Arc<Beatmap>> {
        match self {
            NominatorChange::Changed(beatmap) | NominatorChange::Unchanged(beatmap) => {
                Some(beatmap)
            }
            NominatorChange::Conflict | NominatorChange::NotOnPlanner => None,
        }
    }
}

pub struct BeatmapChanges {
    beatmaps: Arc<BeatmapStore>,
    events: Arc<BeatmapEventStore>,
    users: Arc<UserService>,
    sync: Arc<BeatmapSync>,
    osu: Arc<OsuClient>,
    discord: Arc<dyn DiscordClient>,
    clock: Arc<dyn Clock>,
}

/// Whether someone else already replaced the old nominator, or the new one already is part of the gamemode. A gamemode that
/// is about to be added only has missing nominators.
fn is_conflict(beatmap: &Beatmap, gamemode: Gamemode, old: &Id, new: &Id) -> bool {
    let ids: Vec<&Id> = match beatmap.gamemode(gamemode) {
        Some(mode) => mode.nominators.iter().map(|it| &it.nominator_id).collect(),
        None => vec![&Id::MISSING],
    };
    !ids.contains(&old) || (!new.is_missing() && ids.contains(&new))
}

/// What changing a nominator did, in the order it happened
pub fn nominator_events(
    beatmap: &Beatmap,
    by: &Id,
    gamemode: Gamemode,
    old: &Id,
    new: &Id,
    gamemodes_before: &[Gamemode],
) -> Vec<BeatmapEvent> {
    let event = |kind, nominator: Option<&Id>, old_nominator: Option<&Id>| BeatmapEvent {
        user_id: Some(by.clone()),
        gamemodes: vec![gamemode],
        nominator_id: nominator.cloned(),
        old_nominator_id: old_nominator.cloned(),
        ..BeatmapEvent::new(beatmap.osu_id.clone(), kind, beatmap.date_updated)
    };

    let nominator = if old == new {
        // Only an open spot that stays open, which changes nothing
        None
    } else if old.is_missing() {
        Some(event(BeatmapEventType::NominatorJoined, Some(new), None))
    } else if new.is_missing() {
        Some(event(BeatmapEventType::NominatorLeft, Some(old), None))
    } else {
        Some(event(
            BeatmapEventType::NominatorReplaced,
            Some(new),
            Some(old),
        ))
    };

    let added = (!gamemodes_before.contains(&gamemode))
        .then(|| event(BeatmapEventType::ModeAdded, None, None));
    let removed = beatmap
        .gamemode(gamemode)
        .is_none()
        .then(|| event(BeatmapEventType::ModeRemoved, None, None));
    added.into_iter().chain(nominator).chain(removed).collect()
}

/// The line of a Discord message saying how a nominator changed, ending with the icon of the gamemode, and the colour of
/// the message: `✅ Added <user>` in green, `❌ Removed <user>` in red, `🔄 Replaced <old> with <new>` in orange. `None` when
/// nothing changed. An open spot is `None` or a user with the missing id.
pub fn changed_nominator_line(
    new: Option<&User>,
    old: Option<&User>,
    gamemode: Gamemode,
    icons: &ModeIcons,
) -> Option<(String, EmbedColor)> {
    let new = new.filter(|it| !it.osu_id.is_missing());
    let old = old.filter(|it| !it.osu_id.is_missing());
    let (line, color) = match (new, old) {
        (Some(new), Some(old)) if new.osu_id == old.osu_id => return None,
        (None, None) => return None,
        (Some(new), None) => (
            format!("{ADDED_ICON} Added {}", user_link(new)),
            EmbedColor::Green,
        ),
        (None, Some(old)) => (
            format!("{REMOVED_ICON} Removed {}", user_link(old)),
            EmbedColor::Red,
        ),
        (Some(new), Some(old)) => (
            format!(
                "{REPLACED_ICON} Replaced {} with {}",
                user_link(old),
                user_link(new)
            ),
            EmbedColor::Orange,
        ),
    };
    Some((with_modes(&line, icons, [gamemode]), color))
}

impl BeatmapChanges {
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        events: Arc<BeatmapEventStore>,
        users: Arc<UserService>,
        sync: Arc<BeatmapSync>,
        osu: Arc<OsuClient>,
        discord: Arc<dyn DiscordClient>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        BeatmapChanges {
            beatmaps,
            events,
            users,
            sync,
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

    /// Adds a beatmap osu! has, with open spots in each gamemode, asking osu! with the token of whoever adds it. Fails when
    /// osu! gave no clear answer about the beatmap in time, or no longer accepts the token.
    pub async fn add_beatmap(&self, token: &str, by: &Id, input: &NewBeatmap) -> Result<AddResult> {
        let now = self.now();

        // Only ask osu! for a beatmap that isn't on the planner yet
        if self.find_beatmap(&input.osu_id).is_some() {
            return Ok(AddResult::AlreadyOnPlanner);
        }

        // Someone is waiting for it
        let osu = match osu_id(&input.osu_id) {
            Some(id) => {
                self.osu
                    .find_beatmap_with_id(token, id, OsuWait::Request)
                    .await?
            }
            None => None,
        };
        let Some(osu) = osu else {
            return Ok(AddResult::UnknownToOsu);
        };

        // A gamemode given twice is only added once
        let mut gamemodes: Vec<Gamemode> = Vec::with_capacity(input.gamemodes.len());
        for gamemode in &input.gamemodes {
            if !gamemodes.contains(gamemode) {
                gamemodes.push(*gamemode);
            }
        }

        let mapper_id = planner_id(osu.user_id);
        let mapper = self.users.find_user_by_id(&mapper_id);
        if mapper.is_none_or(|it| it.restricted == Some(true)) {
            // Without a clear answer of osu!, the beatmap is shown with the mapper name osu! gave
            self.users
                .force_find_user_by_id(token, &mapper_id, true, OsuWait::Request)
                .await?;
        }

        let beatmap = Beatmap {
            osu_id: input.osu_id.clone(),
            artist: osu.artist.as_str().into(),
            title: osu.title.as_str().into(),
            note: "".into(),
            mapper: osu.creator.as_str().into(),
            mapper_id,
            status: BeatmapStatus::Pending,
            gamemodes: gamemodes
                .iter()
                .map(|gamemode| {
                    BeatmapGamemode::new(
                        *gamemode,
                        vec![BeatmapNominator::MISSING, BeatmapNominator::MISSING],
                    )
                })
                .collect(),
            date_added: now,
            date_updated: now,
            date_ranked: None,
            main_gamemodes: find_main_gamemodes(&osu).map(Into::into),
        };

        // Asking osu! takes a while, someone else may have added it in the meantime
        if self
            .beatmaps
            .insert_if_missing(beatmap.clone())
            .await?
            .is_some()
        {
            return Ok(AddResult::AlreadyOnPlanner);
        }

        self.events
            .insert(&BeatmapEvent {
                user_id: Some(by.clone()),
                gamemodes: gamemodes.clone(),
                ..BeatmapEvent::new(beatmap.osu_id.clone(), BeatmapEventType::Added, now)
            })
            .await?;

        let editor = self.users.find_user_by_id(by);
        tracing::info!(
            "[CREATE] {} added (beatmap = {})",
            username(editor.as_deref()),
            beatmap.osu_id
        );
        self.send_update(
            &beatmap,
            EmbedColor::Green,
            editor.as_deref(),
            [format!("{ADDED_BEATMAP_ICON} Added to the planner")],
            true,
            &gamemodes,
        );

        let added = self
            .find_beatmap(&beatmap.osu_id)
            .unwrap_or_else(|| Arc::new(beatmap));
        Ok(AddResult::Added(added))
    }

    /// Syncs a beatmap with osu! right away, with the token of whoever asked for it. `None` when it isn't on the planner.
    pub async fn sync_beatmap(
        &self,
        token: &str,
        osu_id: &Id,
        by: &Id,
    ) -> Result<Option<Arc<Beatmap>>> {
        self.sync.sync_beatmap_now(token, osu_id, by).await
    }

    /// `false` when the beatmap is not on the planner, also when someone else deleted it in the meantime
    pub async fn delete_beatmap(&self, by: &Id, osu_id: &Id) -> Result<bool> {
        let Some(beatmap) = self.find_beatmap(osu_id) else {
            return Ok(false);
        };
        if !self.beatmaps.delete_by_id(osu_id).await? {
            return Ok(false);
        }

        let editor = self.users.find_user_by_id(by);
        tracing::info!(
            "[DELETE] {} deleted (beatmap = {})",
            username(editor.as_deref()),
            beatmap.osu_id
        );
        self.send_update(
            &beatmap,
            EmbedColor::Red,
            editor.as_deref(),
            [format!(
                "{DELETED_BEATMAP_ICON} Deleted from the planner · added {}",
                relative_time(beatmap.date_added)
            )],
            true,
            &gamemodes_of(&beatmap),
        );
        Ok(true)
    }

    /// `false` when the beatmap is not on the planner. The same note changes nothing.
    pub async fn update_beatmap_note(&self, by: &Id, osu_id: &Id, note: &str) -> Result<bool> {
        let now = self.now();
        let changed = self
            .beatmaps
            .modify(osu_id, |current| {
                (*current.note != *note).then(|| Beatmap {
                    note: note.into(),
                    date_updated: now,
                    ..current.clone()
                })
            })
            .await?;

        if let Some(beatmap) = changed {
            self.events
                .insert(&BeatmapEvent {
                    user_id: Some(by.clone()),
                    ..BeatmapEvent::new(
                        osu_id.clone(),
                        BeatmapEventType::NoteChanged,
                        beatmap.date_updated,
                    )
                })
                .await?;

            let editor = self.users.find_user_by_id(by);
            tracing::info!(
                "[UPDATE] {} changed note (beatmap = {})",
                username(editor.as_deref()),
                beatmap.osu_id
            );
            let note = if beatmap.note.trim().is_empty() {
                format!("{NOTE_ICON} Note removed")
            } else {
                format!("{NOTE_ICON} Note: {}", short_text(&beatmap.note))
            };
            self.send_update(
                &beatmap,
                EmbedColor::Orange,
                editor.as_deref(),
                [note],
                true,
                &gamemodes_of(&beatmap),
            );
        }

        Ok(self.find_beatmap(osu_id).is_some())
    }

    /// `false` when the beatmap is not on the planner. The same status changes nothing.
    pub async fn update_beatmap_status(
        &self,
        by: &Id,
        osu_id: &Id,
        status: BeatmapStatus,
    ) -> Result<bool> {
        let now = self.now();
        let changed = self
            .beatmaps
            .modify(osu_id, |current| {
                (current.status != status).then(|| Beatmap {
                    status,
                    date_updated: now,
                    date_ranked: if status == BeatmapStatus::Ranked {
                        current.date_ranked.or(Some(now))
                    } else {
                        None
                    },
                    ..current.clone()
                })
            })
            .await?;

        if let Some(beatmap) = changed {
            self.events
                .insert(&BeatmapEvent {
                    user_id: Some(by.clone()),
                    status: Some(status),
                    ..BeatmapEvent::new(
                        osu_id.clone(),
                        BeatmapEventType::StatusChanged,
                        beatmap.date_updated,
                    )
                })
                .await?;

            let editor = self.users.find_user_by_id(by);
            tracing::info!(
                "[UPDATE] {} changed status to {} (beatmap = {})",
                username(editor.as_deref()),
                beatmap.status,
                beatmap.osu_id
            );
            self.send_update(
                &beatmap,
                EmbedColor::Orange,
                editor.as_deref(),
                [format!(
                    "{} Status: {}",
                    status_icon(beatmap.status),
                    readable_status(beatmap.status)
                )],
                true,
                &gamemodes_of(&beatmap),
            );
        }

        Ok(self.find_beatmap(osu_id).is_some())
    }

    /// Replaces a nominator of a gamemode, adding the gamemode when it isn't there yet and removing it when nobody is left in
    /// it while the beatmap has others. See [`replace_nominator`].
    pub async fn update_beatmap_nominator(
        &self,
        by: &Id,
        osu_id: &Id,
        gamemode: Gamemode,
        old: &Id,
        new: &Id,
    ) -> Result<NominatorChange> {
        let now = self.now();
        // Told to every gamemode, also a removed one
        let mut gamemodes_before = Vec::new();
        let mut outcome = NominatorChange::NotOnPlanner;
        let changed = self
            .beatmaps
            .modify(osu_id, |current| {
                gamemodes_before = gamemodes_of(current);
                if is_conflict(current, gamemode, old, new) {
                    outcome = NominatorChange::Conflict;
                    return None;
                }
                outcome = NominatorChange::Unchanged(Arc::new(current.clone()));
                replace_nominator(current, gamemode, old, new, now)
            })
            .await?;
        let Some(beatmap) = changed else {
            return Ok(outcome);
        };

        let events = nominator_events(&beatmap, by, gamemode, old, new, &gamemodes_before);
        self.events.insert_all(&events).await?;

        let editor = self.users.find_user_by_id(by);
        // Someone the planner doesn't know is named by their id
        let nominator = |id: &Id| {
            self.users.find_user_by_id(id).or_else(|| {
                (!id.is_missing())
                    .then(|| Arc::new(User::new(id.clone(), &id.to_string(), Vec::new())))
            })
        };
        let old_nominator = nominator(old);
        let new_nominator = nominator(new);
        // On removing a gamemode it is told to the removed one as well, on adding one to the existing and the new ones
        let to_message = if beatmap.gamemodes.len() > gamemodes_before.len() {
            gamemodes_of(&beatmap)
        } else {
            gamemodes_before
        };
        let change = changed_nominator_line(
            new_nominator.as_deref(),
            old_nominator.as_deref(),
            gamemode,
            &self.discord.icons(),
        );
        tracing::info!(
            "[UPDATE] {} changed nominators from {old} to {new} (beatmap = {})",
            username(editor.as_deref()),
            beatmap.osu_id
        );
        // Nothing to tell when the same nominator stays
        if let Some((line, color)) = change {
            self.send_update(
                &beatmap,
                color,
                editor.as_deref(),
                [line],
                false,
                &to_message,
            );
        }

        Ok(NominatorChange::Changed(beatmap))
    }

    /// A message about a change of a beatmap: the lines saying what changed, then the beatmap, with whoever changed it in the
    /// footer
    fn send_update<S: AsRef<str>>(
        &self,
        beatmap: &Beatmap,
        color: EmbedColor,
        editor: Option<&User>,
        lines: impl IntoIterator<Item = S>,
        confidential: bool,
        gamemodes: &[Gamemode],
    ) {
        self.discord.send_embed(
            beatmap_embed(
                beatmap,
                color,
                footer_of(editor),
                &self.discord.icons(),
                lines,
            ),
            confidential,
            &discord_gamemodes(gamemodes.iter().copied()),
        );
    }
}

fn gamemodes_of(beatmap: &Beatmap) -> Vec<Gamemode> {
    beatmap.gamemodes.iter().map(|it| it.gamemode).collect()
}

/// As Kotlin's `editor?.username` writes it
fn username(user: Option<&User>) -> &str {
    user.map_or("null", |it| &it.username)
}
