use std::collections::HashMap;
use std::sync::Arc;

use jiff::Timestamp;
use parking_lot::Mutex;

use crate::model::{Beatmap, Id};
use crate::osu::{Clock, OsuService};
use crate::service::OsuJobs;
use crate::store::BeatmapStore;

/// Keeps the beatmaps in progress up to date with osu!, a few at a time, the ones that were checked longest ago first. A
/// safety net for anything the followed beatmap events miss. Kotlin's `BackgroundSync`.
pub struct BackgroundSync {
    beatmaps: Arc<BeatmapStore>,
    osu: Arc<OsuService>,
    jobs: Arc<OsuJobs>,
    per_minute: usize,
    clock: Arc<dyn Clock>,
    checked: Mutex<HashMap<Id, Timestamp>>,
}

impl BackgroundSync {
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        osu: Arc<OsuService>,
        jobs: Arc<OsuJobs>,
        per_minute: usize,
        clock: Arc<dyn Clock>,
    ) -> Self {
        BackgroundSync {
            beatmaps,
            osu,
            jobs,
            per_minute,
            clock,
            checked: Mutex::new(HashMap::new()),
        }
    }

    /// Queues the next few, returns which
    pub async fn sync(&self) -> Vec<Id> {
        // The syncs use the planner's own token of osu!, nothing works without it
        if self.osu.find_client_token().await.is_none() {
            return Vec::new();
        }
        let next: Vec<Id> = {
            let mut checked = self.checked.lock();
            let mut in_progress = self.beatmaps.find_all(Beatmap::is_in_progress);
            // Stable, so of those checked at the same moment the order of the planner stays
            in_progress.sort_by_key(|it| {
                checked
                    .get(&it.osu_id)
                    .copied()
                    .unwrap_or(Timestamp::UNIX_EPOCH)
            });
            let next: Vec<Id> = in_progress
                .into_iter()
                .take(self.per_minute)
                .map(|it| it.osu_id.clone())
                .collect();
            let now = self.clock.now();
            for id in &next {
                checked.insert(id.clone(), now);
            }
            next
        };
        self.jobs.sync_beatmaps(next.clone());
        next
    }
}
