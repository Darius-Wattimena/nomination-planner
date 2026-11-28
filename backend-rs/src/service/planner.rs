//! The planner feed of `/v2/planner`: everything in progress, or what changed since a token. The Kotlin `PlannerService`.

use std::collections::HashSet;
use std::sync::Arc;

use super::feed_tokens::FeedTokens;
use crate::model::{
    Beatmap, BeatmapGamemode, Id, PlannerBeatmap, PlannerMode, PlannerNominator, PlannerUpdate,
    User,
};
use crate::store::{BeatmapStore, UserStore};

pub struct PlannerService {
    beatmaps: Arc<BeatmapStore>,
    users: Arc<UserStore>,
    tokens: Arc<FeedTokens>,
}

impl PlannerService {
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        users: Arc<UserStore>,
        tokens: Arc<FeedTokens>,
    ) -> Self {
        Self {
            beatmaps,
            users,
            tokens,
        }
    }

    pub fn tokens(&self) -> &Arc<FeedTokens> {
        &self.tokens
    }

    /// Everything when `since` is missing or isn't a token of this run, otherwise what changed since
    pub fn find(&self, since: Option<&str>) -> PlannerUpdate {
        let token = self.tokens.create(None);
        let Some(versions) = self.tokens.parse(since) else {
            return self.find_all(token);
        };

        // None when it is no longer on the planner or no longer in progress. Read once, it can change in between.
        let changed: Vec<(Id, Option<Arc<Beatmap>>)> = self
            .beatmaps
            .changes()
            .find_since(versions.beatmaps, true)
            .into_iter()
            .map(|id| {
                let beatmap = self
                    .beatmaps
                    .find_by_id(&id)
                    .filter(|beatmap| beatmap.is_in_progress());
                (id, beatmap)
            })
            .collect();
        let beatmaps: Vec<Arc<Beatmap>> = changed
            .iter()
            .filter_map(|(_, beatmap)| beatmap.clone())
            .collect();
        let removed = changed
            .iter()
            .filter(|(_, beatmap)| beatmap.is_none())
            .map(|(id, _)| id.clone())
            .collect();

        // Who changed, and who is on a changed beatmap. Someone who is both once, where the Kotlin backend sent them twice.
        let mut ids = self.users.changes().find_since(versions.users, false);
        let mut on_beatmaps: Vec<Id> = user_ids(&beatmaps)
            .into_iter()
            .filter(|id| !ids.contains(id))
            .collect();
        on_beatmaps.sort();
        ids.extend(on_beatmaps);
        let users: Vec<Arc<User>> = ids
            .iter()
            .filter_map(|id| self.users.find_user(id))
            .collect();

        PlannerUpdate {
            token,
            is_complete: false,
            users,
            beatmaps: beatmaps
                .iter()
                .map(|beatmap| self.to_planner_beatmap(beatmap))
                .collect(),
            removed,
        }
    }

    fn find_all(&self, token: String) -> PlannerUpdate {
        let beatmaps = self.beatmaps.find_all(Beatmap::is_in_progress);
        let used = user_ids(&beatmaps);
        let mut users: Vec<Arc<User>> = self
            .users
            .all_users()
            .into_iter()
            .filter(|user| used.contains(&user.osu_id) || can_nominate(user))
            .collect();
        // The Kotlin backend sends them in no particular order
        users.sort_by(|a, b| a.osu_id.cmp(&b.osu_id));

        PlannerUpdate {
            token,
            is_complete: true,
            users,
            beatmaps: beatmaps
                .iter()
                .map(|beatmap| self.to_planner_beatmap(beatmap))
                .collect(),
            removed: Vec::new(),
        }
    }

    fn to_planner_beatmap(&self, beatmap: &Beatmap) -> PlannerBeatmap {
        PlannerBeatmap {
            id: beatmap.osu_id.clone(),
            artist: beatmap.artist.clone(),
            title: beatmap.title.clone(),
            note: (!beatmap.note.is_empty()).then(|| beatmap.note.clone()),
            mapper: beatmap.mapper_id.clone(),
            mapper_name: self
                .users
                .find_user(&beatmap.mapper_id)
                .is_none()
                .then(|| beatmap.mapper.clone()),
            status: beatmap.status,
            modes: beatmap
                .gamemodes
                .iter()
                .map(|mode| PlannerMode {
                    mode: mode.gamemode,
                    by: nominators(mode),
                })
                .collect(),
            main: beatmap.main_gamemodes.clone(),
            added: beatmap.date_added,
            updated: beatmap.date_updated,
        }
    }
}

fn can_nominate(user: &User) -> bool {
    user.gamemodes.iter().any(|mode| mode.role.can_nominate())
}

/// The mappers and nominators of these beatmaps, without the missing nominator
fn user_ids(beatmaps: &[Arc<Beatmap>]) -> HashSet<Id> {
    let mut ids: HashSet<Id> = beatmaps
        .iter()
        .flat_map(|beatmap| {
            beatmap
                .gamemodes
                .iter()
                .flat_map(|mode| mode.nominators.iter().map(|it| it.nominator_id.clone()))
                .chain(std::iter::once(beatmap.mapper_id.clone()))
        })
        .collect();
    ids.remove(&Id::MISSING);
    ids
}

/// Open spots at the end are left out, one before someone keeps its place
fn nominators(mode: &BeatmapGamemode) -> Vec<PlannerNominator> {
    let last = mode
        .nominators
        .iter()
        .rposition(|it| !it.nominator_id.is_missing())
        .map_or(0, |last| last + 1);
    mode.nominators[..last]
        .iter()
        .map(|it| PlannerNominator {
            user: it.nominator_id.clone(),
            done: it.has_nominated.then_some(true),
        })
        .collect()
}
