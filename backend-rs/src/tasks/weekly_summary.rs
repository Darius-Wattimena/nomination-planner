//! Posts the weekly summary of each gamemode to the public Discord channels of that gamemode, on
//! `discord.weekly-summary.cron` (in UTC) when `discord.weekly-summary.enabled`. The Kotlin backend's `WeeklySummary` task.

use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinHandle;

use super::cron::{InvalidCron, Schedule};
use crate::config;
use crate::osu::Clock;
use crate::service::weekly_summary::WeeklySummaryService;

pub struct WeeklySummary {
    service: Arc<WeeklySummaryService>,
    schedule: Schedule,
    clock: Arc<dyn Clock>,
}

impl WeeklySummary {
    pub fn new(
        service: Arc<WeeklySummaryService>,
        schedule: Schedule,
        clock: Arc<dyn Clock>,
    ) -> Self {
        WeeklySummary {
            service,
            schedule,
            clock,
        }
    }

    /// How long until the next post
    pub fn until_next(&self) -> Duration {
        let now = self.clock.now();
        let next = self.schedule.next_after(now);
        Duration::from_millis((next.as_millisecond() - now.as_millisecond()).max(0) as u64)
    }

    /// Waits for the next time and posts
    pub async fn wait_and_post(&self) {
        self.clock.sleep(self.until_next()).await;
        self.post().await;
    }

    /// Posts now. A failure is logged, the next week is tried again.
    pub async fn post(&self) {
        tracing::info!("Posting the weekly summary");
        if let Err(error) = self.service.post().await {
            tracing::error!("Couldn't post the weekly summary: {error}");
        }
    }
}

/// Starts posting when turned on. Fails on a cron expression that isn't valid, as Spring wouldn't start either.
pub fn start(
    settings: &config::WeeklySummary,
    service: Arc<WeeklySummaryService>,
    clock: Arc<dyn Clock>,
) -> Result<Option<JoinHandle<()>>, InvalidCron> {
    if !settings.enabled {
        return Ok(None);
    }
    let task = WeeklySummary::new(service, Schedule::parse(&settings.cron)?, clock);
    tracing::info!(
        "Posting the weekly summary on '{}' (UTC), next in {} minutes",
        settings.cron,
        task.until_next().as_secs() / 60
    );
    Ok(Some(tokio::spawn(async move {
        loop {
            task.wait_and_post().await;
        }
    })))
}
