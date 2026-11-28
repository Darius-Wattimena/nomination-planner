//! MongoDB documents, the in-memory caches and the change log.
//!
//! Each store reads and writes its collection exactly as the Kotlin datasource of the same name, so both backends can run on
//! the same database: the same fields in the same order, the same types, and fields with their default left out or `null` as
//! the Kotlin backend does. `contract/seed/` holds documents as the Kotlin backend writes them, and the tests check the stores
//! write the same bytes.
//!
//! # Sharing
//!
//! Beatmaps, users and Discord channels are kept in memory and shared by every request and background job, so a store is kept
//! in an `Arc` and used through `&self`:
//!
//! - The values sit in a [`parking_lot::RwLock`]ed map, each in an `Arc`. Reading takes the lock for as long as it takes to
//!   clone a few pointers, never while waiting on MongoDB, and hands out `Arc`s, so nobody copies a beatmap to read it and a
//!   reader never sees one half changed. `parking_lot` rather than `std`, as its locks are smaller, fair to writers under many
//!   readers, and can't be poisoned: a request that panics doesn't take the cache down with it.
//! - Changes are made one at a time, behind a [`tokio::sync::Mutex`] that is held while MongoDB stores the change, like the
//!   `@Synchronized` methods of the Kotlin backend. An async mutex, as it's held across the write to MongoDB. The map is only
//!   changed once MongoDB has the change, so nobody sees what isn't stored.
//! - Every change is marked in the store's [`ChangeLog`] after it is visible, which the feeds ask what changed since.
//!
//! A change that changes nothing writes nothing and marks nothing, so it wakes nobody (tier 1 of the efficiency roadmap,
//! and the Kotlin quirk of a nominator replaced by the same nobody).

pub mod beatmaps;
pub mod change_log;
pub mod discord_listeners;
pub mod document;
pub mod events;
pub mod followed;
pub mod history_import;
pub mod role_history;
pub mod stored_beatmap;
pub mod users;

pub use beatmaps::BeatmapStore;
pub use change_log::ChangeLog;
pub use discord_listeners::{DiscordEventListener, DiscordListenerStore, ReplaceResult};
pub use events::BeatmapEventStore;
pub use followed::FollowedStore;
pub use history_import::{
    HistoryGuess, HistoryImportStore, NominationEvent, NominationKind, Progress,
};
pub use role_history::RoleHistoryStore;
pub use users::UserStore;

/// What can go wrong reading or writing the database
#[derive(Debug)]
pub enum StoreError {
    Mongo(mongodb::error::Error),
    /// A document that can't be read, or a write MongoDB refused
    Document(String),
    /// Adding what is there already
    Exists(String),
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Mongo(error) => write!(f, "MongoDB: {error}"),
            StoreError::Document(message) | StoreError::Exists(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Mongo(error) => Some(error),
            _ => None,
        }
    }
}

impl From<mongodb::error::Error> for StoreError {
    fn from(error: mongodb::error::Error) -> Self {
        StoreError::Mongo(error)
    }
}

use mongodb::options::{ClientOptions, Credential};
use mongodb::{Client, Database};

use crate::config::Mongo;

/// The planner's database, connected as the Kotlin backend's `DatabaseConfig` does: through the srv record of the host with a
/// username and password, else straight to the host and port without logging in.
///
/// Nothing is sent to MongoDB yet, so this succeeds while MongoDB is down; the health check tells when it can't be reached.
pub async fn connect(config: &Mongo) -> Result<Database, Box<dyn std::error::Error + Send + Sync>> {
    let has_credentials = !config.username.trim().is_empty();
    if has_credentials == config.password.trim().is_empty() {
        return Err("Set both mongodb.username and mongodb.password to log in to MongoDB, or neither to connect without logging in".into());
    }

    let mut options = if has_credentials {
        let mut options = ClientOptions::parse(format!("mongodb+srv://{}", config.host)).await?;
        options.credential = Some(
            Credential::builder()
                .username(config.username.clone())
                .password(config.password.clone())
                .source(config.auth_db.clone())
                .build(),
        );
        options
    } else {
        ClientOptions::parse(format!("mongodb://{}:{}", config.host, config.port)).await?
    };
    options.app_name = Some("bnplanner".into());

    Ok(Client::with_options(options)?.database(&config.db))
}
