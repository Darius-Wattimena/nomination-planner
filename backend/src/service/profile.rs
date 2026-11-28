//! The pairings of a profile, the Kotlin `ProfileService`: who a nominator nominated with, by the two nominators of each mode.
//!
//! The Kotlin backend went through every beatmap of the history for each profile. This keeps an index of the beatmaps of
//! each nominator, made once until a beatmap changes, so a profile only goes through its own beatmaps.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::model::{Beatmap, BeatmapStatus, Id, ProfileStatisticsPairInfo};
use crate::store::{BeatmapStore, UserStore};

pub struct ProfileService {
    beatmaps: Arc<BeatmapStore>,
    users: Arc<UserStore>,
    index: Mutex<Option<Index>>,
}

/// The beatmaps of each nominator, in the order of the planner, as of a version of the beatmaps
struct Index {
    version: u64,
    by_nominator: Arc<HashMap<Id, Vec<Arc<Beatmap>>>>,
}

#[derive(Default)]
struct Count {
    pending: u32,
    ranked: u32,
    graved: u32,
}

impl Count {
    fn add(&mut self, status: BeatmapStatus) {
        match status {
            BeatmapStatus::Ranked => self.ranked += 1,
            BeatmapStatus::Graved => self.graved += 1,
            _ => self.pending += 1,
        }
    }
}

impl ProfileService {
    pub fn new(beatmaps: Arc<BeatmapStore>, users: Arc<UserStore>) -> Self {
        Self {
            beatmaps,
            users,
            index: Mutex::new(None),
        }
    }

    /// `findBeatmapsByNominator`: on every page, in the order of the planner
    pub fn find_beatmaps_by_nominator(&self, nominator: &Id) -> Vec<Arc<Beatmap>> {
        self.index().get(nominator).cloned().unwrap_or_default()
    }

    fn index(&self) -> Arc<HashMap<Id, Vec<Arc<Beatmap>>>> {
        // Read first, what changes while indexing makes the next one index again
        let version = self.beatmaps.changes().version();
        let mut index = self.index.lock();
        if let Some(index) = &*index
            && index.version == version
        {
            return index.by_nominator.clone();
        }
        let mut by_nominator: HashMap<Id, Vec<Arc<Beatmap>>> = HashMap::new();
        for beatmap in self.beatmaps.sorted().iter() {
            let mut nominators: Vec<&Id> = beatmap
                .gamemodes
                .iter()
                .flat_map(|mode| mode.nominators.iter().map(|it| &it.nominator_id))
                .collect();
            nominators.sort();
            nominators.dedup();
            for nominator in nominators {
                by_nominator
                    .entry(nominator.clone())
                    .or_default()
                    .push(beatmap.clone());
            }
        }
        let by_nominator = Arc::new(by_nominator);
        *index = Some(Index {
            version,
            by_nominator: by_nominator.clone(),
        });
        by_nominator
    }

    /// `getUserPairing`: who a nominator nominated with, sorted by name. Only the first two nominators of a mode are a pair.
    pub fn get_user_pairing(&self, user_id: &Id) -> Vec<ProfileStatisticsPairInfo> {
        if user_id.is_missing() {
            return Vec::new();
        }
        // In the order they are first found, like the Kotlin backend's map
        let mut counts: Vec<(Id, Count)> = Vec::new();
        let mut places: HashMap<Id, usize> = HashMap::new();
        for beatmap in self.find_beatmaps_by_nominator(user_id) {
            for mode in beatmap.gamemodes.iter() {
                let first = mode.nominators.first().map(|it| &it.nominator_id);
                let second = mode.nominators.get(1).map(|it| &it.nominator_id);
                let other = if first == Some(user_id) {
                    second
                } else if second == Some(user_id) {
                    first
                } else {
                    None
                };
                let Some(other) = other.filter(|other| !other.is_missing()) else {
                    continue;
                };
                let place = *places.entry(other.clone()).or_insert_with(|| {
                    counts.push((other.clone(), Count::default()));
                    counts.len() - 1
                });
                counts[place].1.add(beatmap.status);
            }
        }

        let mut pairs: Vec<ProfileStatisticsPairInfo> = counts
            .into_iter()
            .filter_map(|(id, count)| {
                let user = self.users.find_user(&id)?;
                Some(ProfileStatisticsPairInfo {
                    osu_id: id,
                    name: user.username.clone(),
                    pairing_pending: count.pending,
                    pairing_ranked: count.ranked,
                    pairing_graved: count.graved,
                })
            })
            .collect();
        pairs.sort_by(|a, b| a.name.cmp(&b.name));
        pairs
    }
}
