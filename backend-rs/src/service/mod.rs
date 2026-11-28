//! The planner's rules: beatmaps, users, syncing with osu!, the jobs queue, the role history, feeds and reading. Each service
//! is shared as an `Arc` by the routes and the background tasks, see [`Services`].
//!
//! Like the stores, a service that finds nothing new changes nothing: it writes nothing, marks nothing in a change log and
//! sends no Discord message.

pub mod background;
pub mod beatmap_changes;
pub mod beatmap_reads;
pub mod beatmap_sync;
pub mod feed_tokens;
pub mod history_import;
pub mod jobs;
pub mod live_updates;
pub mod login_users;
pub mod mode_guesser;
pub mod planner;
pub mod profile;
pub mod ranked;
pub mod reading;
pub mod role_history;
pub mod sync;
pub mod text;
pub mod transfer;
pub mod users;
pub mod weekly_summary;

use std::fmt;
use std::sync::Arc;

use mongodb::Database;

pub use beatmap_changes::BeatmapChanges;
pub use beatmap_sync::{BeatmapSync, Nominators};
pub use jobs::OsuJobs;
pub use role_history::RoleHistoryService;
pub use sync::SyncService;
pub use users::UserService;

use crate::config::Config;
use crate::discord::DiscordClient;
use crate::model::{Gamemode, Id};
use crate::osu::{Clock, OsuClient, OsuError, OsuService, OsuSettings};
use crate::store::{
    BeatmapEventStore, BeatmapStore, FollowedStore, RoleHistoryStore, StoreError, UserStore,
};

/// What can go wrong in a service
#[derive(Debug)]
pub enum ServiceError {
    /// osu! gave no clear answer, or no longer accepts the token
    Osu(OsuError),
    Store(StoreError),
    /// osu! gave no token to the planner itself, which the background work needs
    NoToken,
}

pub type Result<T, E = ServiceError> = std::result::Result<T, E>;

impl ServiceError {
    /// osu! gave no clear answer, without a failed call to show for it
    pub fn unavailable(message: impl Into<String>) -> Self {
        ServiceError::Osu(OsuError::Unavailable {
            message: message.into(),
            cause: None,
        })
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServiceError::Osu(error) => error.fmt(f),
            ServiceError::Store(error) => error.fmt(f),
            ServiceError::NoToken => f.write_str("osu! gave no token to the planner"),
        }
    }
}

impl std::error::Error for ServiceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ServiceError::Osu(error) => Some(error),
            ServiceError::Store(error) => Some(error),
            ServiceError::NoToken => None,
        }
    }
}

impl From<OsuError> for ServiceError {
    fn from(error: OsuError) -> Self {
        ServiceError::Osu(error)
    }
}

impl From<StoreError> for ServiceError {
    fn from(error: StoreError) -> Self {
        ServiceError::Store(error)
    }
}

/// An id of the planner as osu! takes it. `None` for one that isn't a number, which osu! doesn't know.
pub fn osu_id(id: &Id) -> Option<u32> {
    id.with_str(|text| text.parse().ok())
}

/// An id osu! gave, as the planner keeps it
pub fn planner_id(id: u32) -> Id {
    Id::from(i64::from(id))
}

/// A gamemode as osu! names it, `None` for one osu! added later, which the planner can't show
pub fn gamemode(name: &str) -> Option<Gamemode> {
    name.parse().ok()
}

/// The gamemode of a difficulty
pub fn from_osu_gamemode(mode: crate::osu::model::Gamemode) -> Gamemode {
    match mode {
        crate::osu::model::Gamemode::Osu => Gamemode::Osu,
        crate::osu::model::Gamemode::Taiko => Gamemode::Taiko,
        crate::osu::model::Gamemode::Fruits => Gamemode::Fruits,
        crate::osu::model::Gamemode::Mania => Gamemode::Mania,
    }
}

/// The gamemodes of a Discord message
pub fn discord_gamemodes(
    gamemodes: impl IntoIterator<Item = Gamemode>,
) -> Vec<crate::discord::Gamemode> {
    gamemodes
        .into_iter()
        .filter_map(|gamemode| crate::discord::Gamemode::from_name(gamemode.as_str()))
        .collect()
}

/// Everything shared by the routes and the background tasks, built once at the start
pub struct Services {
    pub clock: Arc<dyn Clock>,
    pub osu_client: Arc<OsuClient>,
    pub osu_service: Arc<OsuService>,
    pub beatmaps: Arc<BeatmapStore>,
    pub users: Arc<UserStore>,
    pub events: Arc<BeatmapEventStore>,
    pub followed: FollowedStore,
    pub discord: Arc<dyn DiscordClient>,
    pub user_service: Arc<UserService>,
    pub beatmap_sync: Arc<BeatmapSync>,
    pub beatmap_changes: Arc<BeatmapChanges>,
    pub jobs: Arc<OsuJobs>,
    pub sync_service: Arc<SyncService>,
    pub role_history: Arc<RoleHistoryService>,
}

impl Services {
    /// Reads the beatmaps and users into memory, and connects them to osu! as configured
    pub async fn load(
        config: &Config,
        database: &Database,
        discord: Arc<dyn DiscordClient>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let osu_client = Arc::new(OsuClient::with_clock(
            OsuSettings::from_config(&config.osu),
            clock.clone(),
        ));
        Self::with_osu(database, osu_client, discord, clock).await
    }

    /// With an osu! client of its own, like one of a fake osu!
    pub async fn with_osu(
        database: &Database,
        osu_client: Arc<OsuClient>,
        discord: Arc<dyn DiscordClient>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let osu_service = Arc::new(OsuService::new(osu_client.clone(), clock.clone()));
        let beatmaps = Arc::new(BeatmapStore::load(database).await?);
        let users = Arc::new(UserStore::load(database).await?);
        let events = Arc::new(BeatmapEventStore::new(database).await?);
        let followed = FollowedStore::new(database);
        let user_service = Arc::new(UserService::new(
            users.clone(),
            osu_client.clone(),
            discord.clone(),
        ));
        let beatmap_sync = Arc::new(BeatmapSync::new(
            beatmaps.clone(),
            events.clone(),
            user_service.clone(),
            osu_client.clone(),
            discord.clone(),
            clock.clone(),
        ));
        let beatmap_changes = Arc::new(BeatmapChanges::new(
            beatmaps.clone(),
            events.clone(),
            user_service.clone(),
            beatmap_sync.clone(),
            osu_client.clone(),
            discord.clone(),
            clock.clone(),
        ));
        let jobs = OsuJobs::start(
            beatmap_sync.clone(),
            user_service.clone(),
            osu_service.clone(),
        );
        let sync_service = Arc::new(SyncService::new(
            user_service.clone(),
            beatmap_sync.clone(),
            jobs.clone(),
            osu_client.clone(),
            clock.clone(),
        ));
        let role_history = Arc::new(RoleHistoryService::new(
            RoleHistoryStore::new(database),
            osu_client.clone(),
        ));

        Ok(Services {
            clock,
            osu_client,
            osu_service,
            beatmaps,
            users,
            events,
            followed,
            discord,
            user_service,
            beatmap_sync,
            beatmap_changes,
            jobs,
            sync_service,
            role_history,
        })
    }
}
