use std::sync::Arc;

use super::event_pages::{Pages, find_newer};
use crate::model::{Beatmap, BeatmapsetEventType, Id};
use crate::osu::model::BeatmapsetEvent;
use crate::osu::{Backoff, Clock, OsuClient, OsuError, OsuService};
use crate::service::{BeatmapSync, Nominators, OsuJobs, ServiceError, gamemode, planner_id};
use crate::store::{BeatmapStore, FollowedStore};

/// Follows the nominations, qualifications, ranks, resets and disqualifications on osu!
/// (<https://osu.ppy.sh/beatmapsets/events>) of the beatmaps on the planner, so the planner shows them within a minute. A
/// beatmap nominated without being on the planner is imported, unless turned off. Kotlin's `FollowBeatmapEvents`.
pub struct FollowBeatmapEvents {
    followed: FollowedStore,
    osu: Arc<OsuService>,
    sync: Arc<BeatmapSync>,
    beatmaps: Arc<BeatmapStore>,
    jobs: Arc<OsuJobs>,
    import_missing: bool,
    clock: Arc<dyn Clock>,
    backoff: Backoff,
}

impl FollowBeatmapEvents {
    pub const NAME: &str = "beatmapset-events";
    pub const MAX_PAGES: usize = 10;

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        followed: FollowedStore,
        osu: Arc<OsuService>,
        sync: Arc<BeatmapSync>,
        beatmaps: Arc<BeatmapStore>,
        jobs: Arc<OsuJobs>,
        import_missing: bool,
        clock: Arc<dyn Clock>,
    ) -> Self {
        FollowBeatmapEvents {
            followed,
            osu,
            sync,
            beatmaps,
            jobs,
            import_missing,
            backoff: Backoff::new(clock.clone()),
            clock,
        }
    }

    /// Returns how many beatmaps were changed. After a failure it waits longer each time before asking osu! again.
    pub async fn follow(&self) -> usize {
        if self.backoff.is_waiting() {
            return 0;
        }
        match self.follow_newer().await {
            Ok(changed) => {
                self.backoff.succeeded();
                changed
            }
            Err(error) => {
                let seconds = self.backoff.failed();
                tracing::warn!(
                    "Could not follow the beatmap events of osu!, trying again in {seconds} seconds: {error}"
                );
                0
            }
        }
    }

    async fn follow_newer(&self) -> Result<usize, ServiceError> {
        // Also the planner's own token of osu!, so it works without anybody using the planner
        let token = self
            .osu
            .find_client_token()
            .await
            .ok_or(ServiceError::NoToken)?;
        let client = self.osu.client();
        let Some(last) = self.followed.find_last_id(Self::NAME).await? else {
            // What happened before is known from adding and syncing the beatmaps
            let events = client.find_beatmapset_events(&token, 1).await?.events;
            let Some(newest) = events.iter().map(|it| it.id).max() else {
                return Ok(0);
            };
            self.followed
                .save_last_id(Self::NAME, newest as i64)
                .await?;
            tracing::info!("Following the beatmap events of osu! from event {newest} on");
            return Ok(0);
        };
        let last = u64::try_from(last).unwrap_or(0);

        let mut pages = EventPages {
            client,
            token: &token,
        };
        let found = find_newer(&*self.clock, Self::MAX_PAGES, last, &mut pages).await?;

        let mut missing: Vec<(Id, Nominators)> = Vec::new();
        let mut changed = 0;
        let mut failure = None;
        for event in &found.events {
            match self.apply(&token, event, &mut missing).await {
                Ok(true) => changed += 1,
                Ok(false) => {}
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }

        if !missing.is_empty() {
            // osu! tells how they are now, which covers what happened to them since
            tracing::info!(
                "Importing {} beatmaps nominated on osu! that are not on the planner",
                missing.len()
            );
            self.jobs.import_beatmaps(missing);
        }

        // Also when an event failed, the last id already moved past the events that were not read
        if !found.complete {
            // osu! knows how the beatmaps are now. Only afterwards, so the older events don't overwrite what the syncs find.
            let in_progress: Vec<Id> = self
                .beatmaps
                .find_all(Beatmap::is_in_progress)
                .into_iter()
                .map(|it| it.osu_id.clone())
                .collect();
            tracing::warn!(
                "Too many beatmap events of osu! after event {last} to read, syncing {} beatmaps instead",
                in_progress.len()
            );
            self.jobs.sync_beatmaps(in_progress);
        }

        match failure {
            Some(error) => Err(error),
            None => Ok(changed),
        }
    }

    /// Whether the event changed a beatmap
    async fn apply(
        &self,
        token: &str,
        event: &BeatmapsetEvent,
        missing: &mut Vec<(Id, Nominators)>,
    ) -> Result<bool, ServiceError> {
        let changed = self.sync.apply_osu_event(token, event).await?;
        self.followed
            .save_last_id(Self::NAME, event.id as i64)
            .await?;

        if self.import_missing && changed.is_none() {
            self.collect_missing(event, missing);
        }
        if let Some(changed) = &changed
            && is_main_gamemode_unknown(changed, event)
        {
            // Only osu! knows which gamemode needs two nominations, see find_main_gamemodes
            self.jobs.sync_beatmaps([changed.osu_id.clone()]);
        }
        Ok(changed.is_some())
    }

    /// A nomination of a beatmap that is not on the planner, with who nominated which gamemode
    fn collect_missing(&self, event: &BeatmapsetEvent, missing: &mut Vec<(Id, Nominators)>) {
        let Some(osu_id) = event.beatmapset.as_ref().map(|it| planner_id(it.id)) else {
            return;
        };
        let Some(user_id) = event.user_id.map(planner_id) else {
            return;
        };
        if BeatmapsetEventType::from_osu_name(&event.event_type)
            != Some(BeatmapsetEventType::Nominate)
            || self.beatmaps.find_by_id(&osu_id).is_some()
        {
            return;
        }

        let nominated = match missing.iter().position(|(id, _)| *id == osu_id) {
            Some(index) => &mut missing[index].1,
            None => {
                missing.push((osu_id, Nominators::new()));
                &mut missing.last_mut().expect("just added").1
            }
        };
        for mode in event
            .comment
            .iter()
            .flat_map(|it| it.modes.iter().flatten())
        {
            if let Some(gamemode) = gamemode(mode) {
                match nominated.iter_mut().find(|(it, _)| *it == gamemode) {
                    Some((_, users)) => users.push(user_id.clone()),
                    None => nominated.push((gamemode, vec![user_id.clone()])),
                }
            }
        }
    }
}

struct EventPages<'a> {
    client: &'a OsuClient,
    token: &'a str,
}

impl Pages for EventPages<'_> {
    type Event = BeatmapsetEvent;
    type Error = OsuError;

    async fn page(&mut self, index: usize) -> Result<Option<Vec<BeatmapsetEvent>>, OsuError> {
        let page = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let events = self.client.find_beatmapset_events(self.token, page).await?;
        Ok(Some(events.events))
    }

    fn id(event: &BeatmapsetEvent) -> u64 {
        event.id
    }
}

fn is_main_gamemode_unknown(beatmap: &Beatmap, event: &BeatmapsetEvent) -> bool {
    BeatmapsetEventType::from_osu_name(&event.event_type) == Some(BeatmapsetEventType::Nominate)
        && beatmap.gamemodes.len() > 1
        && beatmap.main_gamemodes.as_ref().map(|it| it.len()) != Some(1)
}
