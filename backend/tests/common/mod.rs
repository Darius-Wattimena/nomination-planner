//! Helpers shared by the tests. Each test file that uses them starts with `mod common;`.
#![allow(dead_code)]

pub mod planner;
pub mod reading;
pub mod seed;

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use bnplanner::config::{Config, Mongo, Sources};
use bnplanner::routes::AppState;
use bnplanner::store;
use mongodb::Database;

/// The MongoDB the tests use: the defaults (localhost:27017 without logging in), overridden by the `MONGODB_*` environment
/// variables like the backend itself, so CI or a developer can point somewhere else.
pub fn test_mongo() -> Mongo {
    let env = std::env::vars()
        .filter(|(name, _)| name.to_ascii_uppercase().starts_with("MONGODB"))
        .collect();
    let sources = Sources {
        files: Vec::new(),
        env,
    };
    Config::load(&sources)
        .expect("the test settings are valid")
        .mongodb
}

/// A database of its own for one test, dropped when this goes out of scope, also when the test fails.
pub struct TestDb {
    pub db: Database,
    mongo: Mongo,
}

impl TestDb {
    pub async fn new() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is after 1970")
            .subsec_nanos();
        let mut mongo = test_mongo();
        mongo.db = format!(
            "test_{}_{}_{nanos}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let db = store::connect(&mongo)
            .await
            .expect("connects to the test MongoDB");
        Self { db, mongo }
    }

    pub fn name(&self) -> &str {
        &self.mongo.db
    }

    /// A database with the documents of `contract/seed/`, as the Kotlin backend left them
    pub async fn with_seed() -> Self {
        let test = Self::new().await;
        seed::load(&test.db).await;
        test
    }

    pub fn state(&self) -> AppState {
        AppState {
            db: self.db.clone(),
        }
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        // Drop can't wait for async work, and the client belongs to the runtime of the test, so the database is dropped from
        // a thread of its own with a client of its own
        let mongo = self.mongo.clone();
        let result = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("starts a runtime")
                .block_on(async {
                    store::connect(&mongo).await?.drop().await?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
                })
        })
        .join();
        if !matches!(result, Ok(Ok(()))) && !std::thread::panicking() {
            panic!("Can't drop the test database {}: {result:?}", self.mongo.db);
        }
    }
}
