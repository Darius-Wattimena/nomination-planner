//! Syncs that nobody waits for, the planner shows the results as they come in. The Kotlin backend's `SyncService`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::beatmap_sync::time;
use super::{BeatmapSync, Nominators, OsuJobs, Result, UserService, gamemode, planner_id};
use crate::model::{BeatmapStatus, BeatmapsetEventType, Date, Id};
use crate::osu::model::{BeatmapsetEvent, MeGroup};
use crate::osu::{Clock, OsuClient};

/// A year of nominations, with room to spare
pub const MAX_PAGES: u32 = 2_000;
pub const MAX_DAYS: i32 = 365;

pub struct SyncService {
    users: Arc<UserService>,
    beatmaps: Arc<BeatmapSync>,
    jobs: Arc<OsuJobs>,
    osu: Arc<OsuClient>,
    clock: Arc<dyn Clock>,
}

/// The day as osu! takes it
fn civil(date: Date) -> jiff::civil::Date {
    let (year, month, day) = date.ymd();
    jiff::civil::date(year as i16, month as i8, day as i8)
}

impl SyncService {
    pub fn new(
        users: Arc<UserService>,
        beatmaps: Arc<BeatmapSync>,
        jobs: Arc<OsuJobs>,
        osu: Arc<OsuClient>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        SyncService {
            users,
            beatmaps,
            jobs,
            osu,
            clock,
        }
    }

    /// Queues the beatmaps in progress with one of these statuses, all of them when empty. Returns how many were queued.
    pub fn sync_pending_beatmaps(&self, statuses: &[BeatmapStatus]) -> usize {
        self.jobs
            .sync_beatmaps(self.beatmaps.find_pending_ids(statuses))
    }

    /// How many beatmaps and users are still waiting to be synced
    pub fn find_waiting(&self) -> usize {
        self.jobs.waiting()
    }

    /// `force` to also sync the users the planner already knows, otherwise only the unknown and restricted ones. Returns how
    /// many were queued.
    pub fn sync_users(&self, users: &[Id], force: bool) -> usize {
        let needed: Vec<Id> = users
            .iter()
            .filter(|id| {
                force
                    || self
                        .users
                        .find_user_by_id(id)
                        .is_none_or(|known| known.restricted == Some(true))
            })
            .cloned()
            .collect();
        tracing::info!("Syncing {} of {} users", needed.len(), users.len());
        self.jobs.sync_users(needed)
    }

    /// Syncs everyone in the BN, probationary BN and NAT on osu!, and everyone the planner still has in one of them, who
    /// may have left. Fails when osu! didn't tell who is in one of the groups.
    pub async fn sync_group_members(&self) -> Result<usize> {
        let mut members = Vec::new();
        for group in MeGroup::SUPPORTED_GROUPS {
            members.extend(
                self.osu
                    .find_group_members(group)
                    .await?
                    .into_iter()
                    .map(planner_id),
            );
        }
        let mut seen = HashSet::new();
        members.retain(|id| seen.insert(id.clone()));
        let on_planner: Vec<Id> = self
            .users
            .find_users_in_groups()
            .into_iter()
            .map(|user| user.osu_id.clone())
            .filter(|id| !seen.contains(id))
            .collect();
        tracing::info!(
            "Syncing {} members of the groups on osu!, and {} who are no longer in them",
            members.len(),
            on_planner.len()
        );
        members.extend(on_planner);
        Ok(self.jobs.sync_users(members))
    }

    /// Looks through the nominations on osu! of the last days in the background, and imports the beatmaps that are not on
    /// the planner one by one afterwards. Those osu! no longer has in progress or ranked are left out. Returns `false` when
    /// the same search is still going.
    pub fn import_missing_beatmaps(self: &Arc<Self>, days: i32) -> bool {
        let since = time(self.clock.now()).date().plus_days(-days);
        let service = self.clone();
        self.jobs.search(
            "nominations",
            Box::new(move |token| {
                Box::pin(async move {
                    let missing = service.find_missing_beatmaps(&token, since).await?;
                    service.jobs.import_beatmaps(missing);
                    Ok(())
                })
            }),
        )
    }

    /// Who nominated which gamemode of the beatmaps not on the planner, oldest first, by their id
    pub async fn find_missing_beatmaps(
        &self,
        token: &str,
        since: Date,
    ) -> Result<Vec<(Id, Nominators)>> {
        let start = jiff::Timestamp::from_millisecond(since.start().millis())
            .expect("a day the planner knows is a valid time");
        let mut nominations: Vec<BeatmapsetEvent> = Vec::new();

        for page in 1..=MAX_PAGES {
            let events = self
                .osu
                .find_nominations(token, civil(since), page)
                .await?
                .events;
            let ended = events.is_empty() || events.iter().any(|it| it.created_at < start);
            if page == MAX_PAGES
                && !ended
                && let Some(last) = events.last()
            {
                tracing::warn!(
                    "Stopped looking for nominations on osu! after {MAX_PAGES} pages, at {}",
                    last.created_at
                );
            }
            nominations.extend(events.into_iter().filter(|it| it.created_at >= start));

            // Newest first, so an older one shows where it ends, also when osu! ignores the start
            if ended {
                break;
            }
        }

        let mut nominated: Vec<&BeatmapsetEvent> = nominations
            .iter()
            .filter(|it| {
                BeatmapsetEventType::from_osu_name(&it.event_type)
                    == Some(BeatmapsetEventType::Nominate)
                    && it.user_id.is_some()
            })
            .collect();
        nominated.sort_by_key(|it| it.id);

        // By beatmap, in the order first seen
        let mut order: Vec<Id> = Vec::new();
        let mut by_beatmap: HashMap<Id, Nominators> = HashMap::new();
        for event in nominated {
            let Some(beatmap_id) = event.beatmapset.as_ref().map(|it| planner_id(it.id)) else {
                continue;
            };
            if self.beatmaps.find_beatmap(&beatmap_id).is_some() {
                continue;
            }
            let nominators = by_beatmap.entry(beatmap_id.clone()).or_insert_with(|| {
                order.push(beatmap_id.clone());
                Nominators::new()
            });
            let user_id = planner_id(event.user_id.expect("only nominations with a nominator"));
            for mode in event
                .comment
                .iter()
                .flat_map(|it| it.modes.iter().flatten())
            {
                if let Some(gamemode) = gamemode(mode) {
                    match nominators.iter_mut().find(|(it, _)| *it == gamemode) {
                        Some((_, users)) => users.push(user_id.clone()),
                        None => nominators.push((gamemode, vec![user_id.clone()])),
                    }
                }
            }
        }
        tracing::info!(
            "Found {} nominations on osu! since {since}, of {} beatmaps that are not on the planner",
            nominations.len(),
            order.len()
        );

        Ok(order
            .into_iter()
            .map(|id| {
                let nominators = by_beatmap.remove(&id).unwrap_or_default();
                (id, nominators)
            })
            .collect())
    }
}
