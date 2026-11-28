//! Changing the beatmaps on the planner: adding, deleting, the note, the status and the nominators. The changing parts of the
//! Kotlin backend's `BeatmapService`, with the history they record and the Discord messages they send. Syncing is
//! [`BeatmapSync`]'s.
//!
//! A change that changes nothing does nothing (quirk 3 of `docs/rust-rewrite.md`): it writes nothing, records no event, wakes
//! no planner and sends no message. The Kotlin backend still did all of that for a nominator changed from nobody to nobody.

use std::sync::Arc;

use super::beatmap_sync::{find_main_gamemodes, replace_nominator, time};
use super::text::{
    ADDED_NOMINATOR_ICON, CHANGE_BEATMAP_NOTE_ICON, CREATED_BEATMAP_ICON, DELETED_BEATMAP_ICON,
    REMOVED_NOMINATOR_ICON, describe, readable_gamemode, readable_gamemodes, readable_status,
    status_icon,
};
use super::{BeatmapSync, Result, UserService, discord_gamemodes, osu_id, planner_id};
use crate::discord::{DiscordClient, Editor, EmbedColor, EmbedFooter, EmbedThumbnail};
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

/// The lines of a Discord message about a changed nominator, `getChangedNominatorText`. The gamemode is only mentioned when
/// the beatmap has several.
pub fn changed_nominator_text(
    new: Option<&User>,
    old: Option<&User>,
    several_gamemodes: bool,
    gamemode: Option<Gamemode>,
) -> String {
    // Nothing to tell when nothing changed in the first place
    if new.map(|it| &it.osu_id) == old.map(|it| &it.osu_id) {
        return String::new();
    }
    let mentioned = match gamemode {
        Some(gamemode) if several_gamemodes => format!(" [{}]", readable_gamemode(gamemode)),
        _ => String::new(),
    };

    let mut lines = Vec::new();
    if let Some(new) = new.filter(|it| !it.osu_id.is_missing()) {
        lines.push(format!(
            "{ADDED_NOMINATOR_ICON} **Added [{}](https://osu.ppy.sh/users/{})**{mentioned}",
            new.username, new.osu_id
        ));
    }
    if let Some(old) = old.filter(|it| !it.osu_id.is_missing()) {
        lines.push(format!(
            "{REMOVED_NOMINATOR_ICON} **Removed [{}](https://osu.ppy.sh/users/{})**{mentioned}",
            old.username, old.osu_id
        ));
    }
    lines.join("\n")
}

/// A note as shown in a code block of a Discord message: a line starting with at least two spaces loses them, and a ``` in
/// the note itself would end the code block, so a zero width space in between keeps it as text
fn note_in_code_block(note: &str) -> String {
    let mut text = String::with_capacity(note.len());
    let mut rest = note;
    while let Some(at) = rest.find('\n') {
        text.push_str(&rest[..=at]);
        rest = &rest[at + 1..];
        let spaces = rest.len() - rest.trim_start_matches(' ').len();
        if spaces >= 2 {
            rest = &rest[spaces..];
        }
    }
    text.push_str(rest);
    text.replace("```", "`\u{200B}`\u{200B}`")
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
        let description = format!(
            "{CREATED_BEATMAP_ICON} **Created**\nGame modes: {}{}",
            readable_gamemodes(gamemodes.iter().copied()),
            describe(&beatmap)
        );
        self.send_update(
            &beatmap,
            &description,
            EmbedColor::Green,
            editor.as_deref(),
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
        let description = format!("{DELETED_BEATMAP_ICON} **Deleted**{}", describe(&beatmap));
        self.send_update(
            &beatmap,
            &description,
            EmbedColor::Red,
            editor.as_deref(),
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
                format!("{CHANGE_BEATMAP_NOTE_ICON} **Removed note**")
            } else {
                format!(
                    "{CHANGE_BEATMAP_NOTE_ICON} **Updated note**\n```{}```",
                    note_in_code_block(&beatmap.note)
                )
            };
            let description = format!("{note}{}", describe(&beatmap));
            self.send_update(
                &beatmap,
                &description,
                EmbedColor::Orange,
                editor.as_deref(),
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
            let description = format!(
                "{} **Updated status to {}**{}",
                status_icon(beatmap.status),
                readable_status(beatmap.status),
                describe(&beatmap)
            );
            self.send_update(
                &beatmap,
                &description,
                EmbedColor::Orange,
                editor.as_deref(),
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
        let old_nominator = self.users.find_user_by_id(old);
        let new_nominator = self.users.find_user_by_id(new);
        // On removing a gamemode it is told to the removed one as well, on adding one to the existing and the new ones
        let to_message = if beatmap.gamemodes.len() > gamemodes_before.len() {
            gamemodes_of(&beatmap)
        } else {
            gamemodes_before
        };
        let text = changed_nominator_text(
            new_nominator.as_deref(),
            old_nominator.as_deref(),
            to_message.len() > 1,
            Some(gamemode),
        );
        tracing::info!(
            "[UPDATE] {} changed nominators from {old} to {new} (beatmap = {})",
            username(editor.as_deref()),
            beatmap.osu_id
        );
        let description = format!(
            "{text}\nGame modes: {}{}",
            readable_gamemodes(to_message.iter().copied()),
            describe(&beatmap)
        );
        self.send_update(
            &beatmap,
            &description,
            EmbedColor::Blue,
            editor.as_deref(),
            false,
            &to_message,
        );

        Ok(NominatorChange::Changed(beatmap))
    }

    /// A message about a change of a beatmap: its cover as the thumbnail, and who changed it in the footer when the planner
    /// knows them
    fn send_update(
        &self,
        beatmap: &Beatmap,
        description: &str,
        color: EmbedColor,
        editor: Option<&User>,
        confidential: bool,
        gamemodes: &[Gamemode],
    ) {
        let editor = editor.and_then(|user| {
            osu_id(&user.osu_id).map(|osu_id| Editor {
                username: &user.username,
                osu_id,
            })
        });
        self.discord.send(
            description,
            color,
            EmbedThumbnail::new(format!("https://b.ppy.sh/thumb/{}l.jpg", beatmap.osu_id)),
            EmbedFooter::editor(editor),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_lines_starting_with_two_spaces() {
        assert_eq!(
            note_in_code_block("first\n    second\n third\n\n  \nlast"),
            "first\nsecond\n third\n\n\nlast"
        );
    }

    #[test]
    fn keeps_code_blocks_as_text() {
        assert_eq!(
            note_in_code_block("a ```b``` c"),
            "a `\u{200B}`\u{200B}`b`\u{200B}`\u{200B}` c"
        );
    }
}
