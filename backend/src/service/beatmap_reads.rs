//! Reading beatmaps: the reading half of the Kotlin `BeatmapService` (one beatmap, its history, the table and its count),
//! with the users of a beatmap put in (`toExposedBeatmap`), and the former nominators of `UserService`.
//!
//! The changes of `BeatmapService` (adding, deleting, nominators, status, note) are `BeatmapChanges`'s, syncing is
//! `BeatmapSync`'s.

use std::collections::HashSet;
use std::sync::Arc;

use crate::model::{
    Beatmap, BeatmapFilter, ExposedBeatmap, ExposedBeatmapEvent, ExposedBeatmapGamemode,
    ExposedBeatmapNominator, Gamemode, Id, PageLimit, Role, User,
};
use crate::store::{BeatmapEventStore, BeatmapStore, UserStore};

/// How much of the history of a beatmap is shown
pub const HISTORY_SIZE: i64 = 50;

pub struct BeatmapReads {
    beatmaps: Arc<BeatmapStore>,
    users: Arc<UserStore>,
    events: Arc<BeatmapEventStore>,
}

impl BeatmapReads {
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        users: Arc<UserStore>,
        events: Arc<BeatmapEventStore>,
    ) -> Self {
        Self {
            beatmaps,
            users,
            events,
        }
    }

    pub fn find_beatmap(&self, id: &Id) -> Option<Arc<Beatmap>> {
        self.beatmaps.find_by_id(id)
    }

    pub fn find_exposed_beatmap(&self, id: &Id) -> Option<ExposedBeatmap> {
        self.find_beatmap(id)
            .map(|beatmap| self.to_exposed_beatmap(&beatmap))
    }

    /// The newest of what happened to a beatmap, also of one that isn't on the planner (anymore)
    pub async fn find_events(&self, id: &Id) -> crate::store::Result<Vec<ExposedBeatmapEvent>> {
        let events = self.events.find_newest(id, HISTORY_SIZE).await?;
        Ok(events
            .into_iter()
            .map(|event| ExposedBeatmapEvent {
                kind: event.kind,
                at: event.at,
                user: event.user_id.map(|id| self.find_user_or_unknown(&id)),
                gamemodes: event.gamemodes,
                nominator: event.nominator_id.map(|id| self.find_user_or_unknown(&id)),
                old_nominator: event
                    .old_nominator_id
                    .map(|id| self.find_user_or_unknown(&id)),
                status: event.status,
                osu_event: event.osu_event,
            })
            .collect())
    }

    pub fn count_beatmaps(&self, filter: &BeatmapFilter) -> usize {
        let accepts = accepts(filter);
        self.beatmaps.count(accepts)
    }

    /// A page of the table, the first is 1; a page before it is the first. Stops going through the beatmaps once the page is
    /// full.
    pub fn find_beatmaps(
        &self,
        filter: &BeatmapFilter,
        page_number: i64,
        page_limit: PageLimit,
    ) -> Vec<ExposedBeatmap> {
        self.beatmaps
            .find_page(accepts(filter), page_number, page_limit)
            .iter()
            .map(|beatmap| self.to_exposed_beatmap(beatmap))
            .collect()
    }

    /// `UserService.findUserById`: the missing nominator is "None"
    pub fn find_user_by_id(&self, id: &Id) -> Option<Arc<User>> {
        if id.is_missing() {
            return Some(Arc::new(User::new(Id::MISSING, "None", Vec::new())));
        }
        self.users.find_user(id)
    }

    fn find_user_or_unknown(&self, id: &Id) -> Arc<User> {
        self.find_user_by_id(id)
            .unwrap_or_else(|| Arc::new(User::new(id.clone(), "Unknown", Vec::new())))
    }

    /// `UserService.findFormerNominators`: everyone who nominated before in a gamemode they have no role in now, by name.
    /// Only those of `gamemode`, or all of them, thousands after the ranked history.
    ///
    /// TODO(phase 5): `UserService::find_former_nominators` once merged.
    pub fn find_former_nominators(&self, gamemode: Option<Gamemode>) -> Vec<Arc<User>> {
        let mut found: Vec<(String, Arc<User>)> = self
            .users
            .all_users()
            .into_iter()
            .filter(|user| {
                user.gamemodes.iter().any(|it| {
                    it.role == Role::Former
                        && gamemode.is_none_or(|gamemode| it.gamemode == gamemode)
                })
            })
            .map(|user| (user.username.to_lowercase(), user))
            .collect();
        found.sort_by(|(a, first), (b, second)| {
            a.cmp(b).then_with(|| first.osu_id.cmp(&second.osu_id))
        });
        found.into_iter().map(|(_, user)| user).collect()
    }

    /// With the users instead of their ids
    pub fn to_exposed_beatmap(&self, beatmap: &Beatmap) -> ExposedBeatmap {
        // Shown with the name osu! gave, until the planner knows the mapper
        let mapper = self.find_user_by_id(&beatmap.mapper_id).unwrap_or_else(|| {
            Arc::new(User::new(
                beatmap.mapper_id.clone(),
                &beatmap.mapper,
                Vec::new(),
            ))
        });
        ExposedBeatmap {
            osu_id: beatmap.osu_id.clone(),
            artist: beatmap.artist.clone(),
            title: beatmap.title.clone(),
            note: beatmap.note.clone(),
            mapper,
            status: beatmap.status,
            gamemodes: beatmap
                .gamemodes
                .iter()
                .map(|mode| ExposedBeatmapGamemode {
                    gamemode: mode.gamemode,
                    // Keeps their place, a gamemode always has two nominators
                    nominators: mode
                        .nominators
                        .iter()
                        .map(|it| ExposedBeatmapNominator {
                            nominator: self.find_user_or_unknown(&it.nominator_id),
                            has_nominated: it.has_nominated,
                        })
                        .collect(),
                    guessed: mode.guessed.then_some(true),
                })
                .collect(),
            date_added: beatmap.date_added,
            date_updated: beatmap.date_updated,
            date_ranked: beatmap.date_ranked,
            main_gamemodes: beatmap.main_gamemodes.clone(),
        }
    }
}

/// `setupFilter`. Goes through every beatmap of the history, so the cheapest checks come first and nothing is made for each.
pub fn accepts(filter: &BeatmapFilter) -> impl Fn(&Beatmap) -> bool + '_ {
    let page = filter.page;
    let search = filter
        .search
        .as_deref()
        .filter(|search| !search.is_empty())
        .map(str::to_lowercase);
    let nominators: Option<&HashSet<Id>> = filter.nominators.as_ref().filter(|it| !it.is_empty());
    let gamemodes: Option<&HashSet<Gamemode>> =
        filter.gamemodes.as_ref().filter(|it| !it.is_empty());
    move |beatmap: &Beatmap| {
        page.shows(beatmap.status)
            && gamemodes.is_none_or(|gamemodes| {
                beatmap
                    .gamemodes
                    .iter()
                    .any(|mode| gamemodes.contains(&mode.gamemode))
            })
            && nominators.is_none_or(|nominators| {
                beatmap.gamemodes.iter().any(|mode| {
                    mode.nominators
                        .iter()
                        .any(|it| nominators.contains(&it.nominator_id))
                })
            })
            && search.as_deref().is_none_or(|search| {
                contains_ignoring_case(&beatmap.artist, search)
                    || contains_ignoring_case(&beatmap.title, search)
                    || contains_ignoring_case(&beatmap.mapper, search)
            })
    }
}

/// Like Kotlin's `contains(search, ignoreCase = true)`, `search` already in lower case
fn contains_ignoring_case(text: &str, search: &str) -> bool {
    if text.is_ascii() && search.is_ascii() {
        let (text, search) = (text.as_bytes(), search.as_bytes());
        return search.is_empty()
            || text
                .windows(search.len())
                .any(|window| window.eq_ignore_ascii_case(search));
    }
    text.to_lowercase().contains(search)
}
