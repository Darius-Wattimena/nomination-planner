//! Who was in which group that could nominate, and when: from the staff log of the osu! wiki until 27 October 2023, and the
//! group history of osu! since. The Kotlin backend's `RoleHistoryService`.

use std::sync::Arc;

use serde::Deserialize;

use super::beatmap_sync::time;
use super::{Result, gamemode, planner_id};
use crate::model::{Date, Id, NominationGroup, RoleChange, RoleChangeKind, RoleChangeSource};
use crate::osu::OsuClient;
use crate::osu::model::{GroupEvent, GroupEventType, MeGroup};
use crate::store::RoleHistoryStore;

/// The staff log as made by `scripts/staff-log.py`, the one the Kotlin backend has as a resource
pub const STAFF_LOG: &str =
    include_str!("../../../backend/src/main/resources/history/staff-log.json");
pub const MAX_PAGES: usize = 1_000;

pub struct RoleHistoryService {
    store: RoleHistoryStore,
    osu: Arc<OsuClient>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StaffLogEntry {
    user_id: String,
    username: String,
    group: NominationGroup,
    kind: RoleChangeKind,
    at: String,
    #[serde(default)]
    gamemodes: Vec<String>,
}

/// The staff log. A change with a date that can't be read is left out and logged.
pub fn read_staff_log(json: &str) -> serde_json::Result<Vec<RoleChange>> {
    let entries: Vec<StaffLogEntry> = serde_json::from_str(json)?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| {
            let Ok(at) = entry.at.parse::<Date>() else {
                tracing::warn!(
                    "Leaving out a change of the staff log with date {} (user {})",
                    entry.at,
                    entry.user_id
                );
                return None;
            };
            Some(RoleChange {
                user_id: Id::from(entry.user_id),
                username: entry.username.into(),
                group: entry.group,
                kind: entry.kind,
                at,
                gamemodes: entry
                    .gamemodes
                    .iter()
                    .filter_map(|mode| gamemode(mode))
                    .collect(),
                source: RoleChangeSource::StaffLog,
            })
        })
        .collect())
}

/// The change, `None` when it is not about a group that could nominate
pub fn to_role_change(event: &GroupEvent) -> Option<RoleChange> {
    let group = NominationGroup::from_osu_id(&event.group_id.to_string())?;
    let user_id = planner_id(event.user_id?);
    let kind = match event.kind()? {
        GroupEventType::UserAdd | GroupEventType::UserAddPlaymodes => RoleChangeKind::Added,
        GroupEventType::UserRemove | GroupEventType::UserRemovePlaymodes => RoleChangeKind::Removed,
    };
    Some(RoleChange {
        user_id,
        username: event.user_name.as_deref().unwrap_or("Unknown").into(),
        group,
        kind,
        at: time(event.created_at).date(),
        gamemodes: event
            .playmodes
            .iter()
            .flatten()
            .filter_map(|mode| gamemode(mode))
            .collect(),
        source: RoleChangeSource::Osu,
    })
}

impl RoleHistoryService {
    pub fn new(store: RoleHistoryStore, osu: Arc<OsuClient>) -> Self {
        RoleHistoryService { store, osu }
    }

    pub async fn find_all(&self) -> Result<Vec<RoleChange>> {
        Ok(self.store.list().await?)
    }

    /// Returns how many changes were not known yet
    pub async fn save_all(&self, changes: &[RoleChange]) -> Result<usize> {
        Ok(self.store.save_all(changes).await?)
    }

    /// Saves the staff log, and reads the whole group history of osu! of the groups that can nominate. Returns how many
    /// changes were not known yet.
    pub async fn import_history(&self) -> Result<usize> {
        let staff_log =
            read_staff_log(STAFF_LOG).expect("the staff log of the Kotlin backend can be read");
        let staff_log = self.save_all(&staff_log).await?;
        let mut osu = 0;
        for group in MeGroup::SUPPORTED_GROUPS {
            let mut cursor: Option<String> = None;
            let mut changes = Vec::new();
            for _ in 0..MAX_PAGES {
                let page = self
                    .osu
                    .find_group_history(group, cursor.as_deref())
                    .await?;
                changes.extend(page.events.iter().filter_map(to_role_change));
                cursor = page.cursor_string;
                if cursor.is_none() || page.events.is_empty() {
                    break;
                }
            }
            osu += self.save_all(&changes).await?;
        }
        tracing::info!(
            "Saved the role history: {staff_log} new changes of the staff log, {osu} of osu!"
        );
        Ok(staff_log + osu)
    }
}
