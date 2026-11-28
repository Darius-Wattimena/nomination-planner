use std::sync::Arc;
use std::time::Duration;

use super::event_pages::{Pages, find_newer};
use crate::osu::model::{GroupEvent, MeGroup};
use crate::osu::{Backoff, Clock, OsuClient, OsuError};
use crate::service::role_history::to_role_change;
use crate::service::{RoleHistoryService, ServiceError, UserService};
use crate::store::FollowedStore;

/// Follows who joins or leaves the BN, probationary BN and NAT on osu! (<https://osu.ppy.sh/groups/history>), and their
/// gamemodes, so the planner knows who can nominate without a sync of the users. Kotlin's `FollowGroups`.
pub struct FollowGroups {
    followed: FollowedStore,
    osu: Arc<OsuClient>,
    users: Arc<UserService>,
    role_history: Arc<RoleHistoryService>,
    clock: Arc<dyn Clock>,
    backoff: Backoff,
}

impl FollowGroups {
    pub const GROUPS: [u32; 3] = [MeGroup::BN, MeGroup::PBN, MeGroup::NAT];
    pub const MAX_PAGES: usize = 10;

    pub fn new(
        followed: FollowedStore,
        osu: Arc<OsuClient>,
        users: Arc<UserService>,
        role_history: Arc<RoleHistoryService>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        FollowGroups {
            followed,
            osu,
            users,
            role_history,
            backoff: Backoff::new(clock.clone()),
            clock,
        }
    }

    /// Returns how many users were changed. After a failure it waits longer each time before asking osu! again, without
    /// asking about the other groups.
    pub async fn follow(&self) -> usize {
        if self.backoff.is_waiting() {
            return 0;
        }
        let mut changed = 0;
        for (index, group) in Self::GROUPS.into_iter().enumerate() {
            if index > 0 {
                self.clock.sleep(Duration::from_secs(1)).await;
            }
            match self.follow_group(group).await {
                Ok(count) => changed += count,
                Err(error) => {
                    let seconds = self.backoff.failed();
                    tracing::warn!(
                        "Could not follow the groups of osu!, trying again in {seconds} seconds: {error}"
                    );
                    return 0;
                }
            }
        }
        self.backoff.succeeded();
        changed
    }

    async fn follow_group(&self, group: u32) -> Result<usize, ServiceError> {
        let name = format!("group-history-{group}");
        let Some(last) = self.followed.find_last_id(&name).await? else {
            // Who is in the groups now is known from user syncs
            let events = self.osu.find_group_history(group, None).await?.events;
            let Some(newest) = events.iter().map(|it| it.id).max() else {
                return Ok(0);
            };
            self.followed.save_last_id(&name, newest as i64).await?;
            tracing::info!("Following group {group} of osu! from event {newest} on");
            return Ok(0);
        };
        let last = u64::try_from(last).unwrap_or(0);

        let mut pages = GroupPages {
            osu: &self.osu,
            group,
            cursor: None,
        };
        let found = find_newer(&*self.clock, Self::MAX_PAGES, last, &mut pages).await?;

        if !found.complete {
            tracing::warn!(
                "Too many changes of group {group} on osu! after event {last} to read, a sync of the users shows the rest"
            );
        }

        let mut changed = 0;
        for event in &found.events {
            if self.users.apply_group_event(event).await?.is_some() {
                changed += 1;
            }
            // Also when the planner knew already, the history keeps when it happened
            if let Some(change) = to_role_change(event) {
                self.role_history.save_all(&[change]).await?;
            }
            self.followed.save_last_id(&name, event.id as i64).await?;
        }
        Ok(changed)
    }
}

/// The pages of a group, each found with the cursor of the page before
struct GroupPages<'a> {
    osu: &'a OsuClient,
    group: u32,
    cursor: Option<String>,
}

impl Pages for GroupPages<'_> {
    type Event = GroupEvent;
    type Error = OsuError;

    async fn page(&mut self, index: usize) -> Result<Option<Vec<GroupEvent>>, OsuError> {
        if index > 0 && self.cursor.is_none() {
            return Ok(None);
        }
        let page = self
            .osu
            .find_group_history(self.group, self.cursor.as_deref())
            .await?;
        self.cursor = page.cursor_string;
        Ok(Some(page.events))
    }

    fn id(event: &GroupEvent) -> u64 {
        event.id
    }
}
