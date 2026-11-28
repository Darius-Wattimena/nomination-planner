//! The stores and reading services on a database of their own, like `Planner` of the Kotlin tests

use std::sync::Arc;
use std::time::Duration;

use bnplanner::model::{Beatmap, Gamemode, Id, Role, User, UserGamemode};
use bnplanner::service::feed_tokens::FeedTokens;
use bnplanner::service::reading::{Reading, ReadingOptions};
use bnplanner::store::{BeatmapEventStore, BeatmapStore, UserStore};

use super::TestDb;

pub struct Stores {
    pub db: TestDb,
    pub beatmaps: Arc<BeatmapStore>,
    pub users: Arc<UserStore>,
    pub events: Arc<BeatmapEventStore>,
}

/// A nominator in this gamemode
pub fn nominator(gamemode: Gamemode) -> UserGamemode {
    UserGamemode::new(gamemode, Role::Nominator)
}

impl Stores {
    pub async fn new() -> Self {
        Self::on(TestDb::new().await).await
    }

    pub async fn on(db: TestDb) -> Self {
        let beatmaps = Arc::new(BeatmapStore::load(&db.db).await.unwrap());
        let users = Arc::new(UserStore::load(&db.db).await.unwrap());
        let events = Arc::new(BeatmapEventStore::new(&db.db).await.unwrap());
        Self {
            db,
            beatmaps,
            users,
            events,
        }
    }

    pub fn tokens(&self) -> Arc<FeedTokens> {
        Arc::new(FeedTokens::new(self.beatmaps.clone(), self.users.clone()))
    }

    /// Everything reading needs, waiting `wait` in the long-poll
    pub fn reading(&self, wait: Duration) -> Reading {
        Reading::new(
            self.beatmaps.clone(),
            self.users.clone(),
            self.events.clone(),
            ReadingOptions::new(wait),
        )
    }

    pub async fn user(&self, id: &str, name: &str, gamemodes: &[UserGamemode]) -> Arc<User> {
        self.users
            .save_user(User::new(id, name, gamemodes.to_vec()))
            .await
            .unwrap()
    }

    /// Stores it as it is, added or replaced
    pub async fn save(&self, beatmap: Beatmap) -> Arc<Beatmap> {
        self.beatmaps.update(beatmap).await.unwrap()
    }

    pub async fn delete(&self, id: &str) {
        self.beatmaps.delete_by_id(&Id::from(id)).await.unwrap();
    }
}
