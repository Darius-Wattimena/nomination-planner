//! Everything the reading endpoints need (phase 2), built once at the start and shared by the routes.
//!
//! TODO(phase 5): fold into the `Services` of the phase 5 session once both are merged.

use std::sync::Arc;
use std::time::Duration;

use super::beatmap_reads::BeatmapReads;
use super::feed_tokens::FeedTokens;
use super::live_updates::LiveUpdates;
use super::planner::PlannerService;
use super::profile::ProfileService;
use super::ranked::{REBUILD_EVERY, RankedService};
use crate::osu::{Clock, SystemClock};
use crate::store::{BeatmapEventStore, BeatmapStore, UserStore};

/// What can be set apart from the configuration, only by tests
#[derive(Clone)]
pub struct ReadingOptions {
    /// How long `/v2/planner/wait` waits, `planner.wait-millis`
    pub wait: Duration,
    /// How often the ranked feed may be put together again while ranked beatmaps keep changing. 30 seconds, `Duration::ZERO`
    /// for a feed that is always current, like the replay of `contract/` needs.
    pub ranked_rebuild_every: Duration,
    pub clock: Arc<dyn Clock>,
}

impl ReadingOptions {
    pub fn new(wait: Duration) -> Self {
        Self {
            wait,
            ranked_rebuild_every: REBUILD_EVERY,
            clock: Arc::new(SystemClock),
        }
    }
}

pub struct Reading {
    pub beatmaps: Arc<BeatmapStore>,
    pub users: Arc<UserStore>,
    pub events: Arc<BeatmapEventStore>,
    pub tokens: Arc<FeedTokens>,
    pub planner: Arc<PlannerService>,
    pub ranked: Arc<RankedService>,
    pub live: LiveUpdates,
    pub beatmap_reads: Arc<BeatmapReads>,
    pub profile: Arc<ProfileService>,
}

impl Reading {
    /// Has to be made inside the tokio runtime, see [`LiveUpdates::new`]
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        users: Arc<UserStore>,
        events: Arc<BeatmapEventStore>,
        options: ReadingOptions,
    ) -> Self {
        let tokens = Arc::new(FeedTokens::new(beatmaps.clone(), users.clone()));
        let planner = Arc::new(PlannerService::new(
            beatmaps.clone(),
            users.clone(),
            tokens.clone(),
        ));
        let ranked = Arc::new(RankedService::with_rebuild(
            beatmaps.clone(),
            users.clone(),
            tokens.clone(),
            options.ranked_rebuild_every,
            options.clock,
        ));
        let live = LiveUpdates::new(planner.clone(), &beatmaps, &users, options.wait);
        let beatmap_reads = Arc::new(BeatmapReads::new(
            beatmaps.clone(),
            users.clone(),
            events.clone(),
        ));
        let profile = Arc::new(ProfileService::new(beatmaps.clone(), users.clone()));
        Self {
            beatmaps,
            users,
            events,
            tokens,
            planner,
            ranked,
            live,
            beatmap_reads,
            profile,
        }
    }
}
