use mongodb::bson::{Document, doc};
use mongodb::{Collection, Database};

use super::Result;
use super::document as field;

pub const COLLECTION: &str = "followed";

/// The last event handled of everything followed on osu!, so a restart continues where it stopped, the Kotlin backend's
/// `FollowedDataSource`
#[derive(Clone)]
pub struct FollowedStore {
    collection: Collection<Document>,
}

impl FollowedStore {
    pub fn new(database: &Database) -> Self {
        FollowedStore {
            collection: database.collection(COLLECTION),
        }
    }

    pub async fn find_last_id(&self, name: &str) -> Result<Option<i64>> {
        match self.collection.find_one(doc! { "_id": name }).await? {
            Some(document) => field::optional_long(&document, "lastId"),
            None => Ok(None),
        }
    }

    pub async fn save_last_id(&self, name: &str, id: i64) -> Result<()> {
        self.collection
            .replace_one(doc! { "_id": name }, doc! { "_id": name, "lastId": id })
            .upsert(true)
            .await?;
        Ok(())
    }
}
