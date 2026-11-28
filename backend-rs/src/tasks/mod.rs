//! Work that runs on its own: following the beatmap events and groups of osu!, and the background sync. Each is off unless
//! `osu.follow-events.enabled`, `osu.follow-groups.enabled` or `osu.background-sync.enabled` is set, like the Kotlin
//! backend's `@ConditionalOnProperty` tasks.
//!
//! Like Spring's `fixedDelay` with the same `initialDelay`, each waits its interval, does its work, and waits again. Waiting
//! goes through the [`Clock`], so tests don't wait.

mod background_sync;
pub mod cron;
mod event_pages;
mod follow_events;
mod follow_groups;
pub mod weekly_summary;

use std::sync::Arc;
use std::time::Duration;

pub use background_sync::BackgroundSync;
pub use event_pages::{Found, Pages, find_newer};
pub use follow_events::FollowBeatmapEvents;
pub use follow_groups::FollowGroups;
use tokio::task::JoinHandle;

use crate::config;
use crate::osu::Clock;
use crate::service::Services;

/// The background sync runs once a minute
pub const BACKGROUND_SYNC_EVERY: Duration = Duration::from_secs(60);

/// Whether any task is turned on, so the planner has to keep the beatmaps and users in memory for them
pub fn any_enabled(osu: &config::Osu) -> bool {
    osu.background_sync.enabled || osu.follow_events.enabled || osu.follow_groups.enabled
}

/// Repeats `work` forever, waiting `every` before each time
fn every<F, Fut>(clock: Arc<dyn Clock>, every: Duration, mut work: F) -> JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send,
{
    tokio::spawn(async move {
        loop {
            clock.sleep(every).await;
            work().await;
        }
    })
}

/// Starts the tasks that are turned on. Stopping them is aborting their handles.
pub fn start(osu: &config::Osu, services: &Services) -> Vec<JoinHandle<()>> {
    let mut started = Vec::new();
    let clock = services.clock.clone();

    if osu.background_sync.enabled {
        let task = Arc::new(BackgroundSync::new(
            services.beatmaps.clone(),
            services.osu_service.clone(),
            services.jobs.clone(),
            osu.background_sync.per_minute as usize,
            clock.clone(),
        ));
        tracing::info!(
            "Syncing {} beatmaps in progress every minute",
            osu.background_sync.per_minute
        );
        started.push(every(clock.clone(), BACKGROUND_SYNC_EVERY, move || {
            let task = task.clone();
            async move {
                task.sync().await;
            }
        }));
    }

    if osu.follow_events.enabled {
        let task = Arc::new(FollowBeatmapEvents::new(
            services.followed.clone(),
            services.osu_service.clone(),
            services.beatmap_sync.clone(),
            services.beatmaps.clone(),
            services.jobs.clone(),
            osu.follow_events.import_missing,
            clock.clone(),
        ));
        tracing::info!(
            "Following the beatmap events of osu! every {} seconds",
            osu.follow_events.every_seconds
        );
        started.push(every(
            clock.clone(),
            Duration::from_secs(osu.follow_events.every_seconds),
            move || {
                let task = task.clone();
                async move {
                    task.follow().await;
                }
            },
        ));
    }

    if osu.follow_groups.enabled {
        let task = Arc::new(FollowGroups::new(
            services.followed.clone(),
            services.osu_client.clone(),
            services.user_service.clone(),
            services.role_history.clone(),
            clock.clone(),
        ));
        tracing::info!(
            "Following the groups of osu! every {} seconds",
            osu.follow_groups.every_seconds
        );
        started.push(every(
            clock,
            Duration::from_secs(osu.follow_groups.every_seconds),
            move || {
                let task = task.clone();
                async move {
                    task.follow().await;
                }
            },
        ));
    }

    started
}
