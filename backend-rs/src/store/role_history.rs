use std::collections::{HashMap, HashSet};

use mongodb::bson::{Bson, Document, doc};
use mongodb::{Collection, Database};

use super::Result;
use super::document::{self as field, BATCH_SIZE};
use crate::model::RoleChange;

pub const COLLECTION: &str = "roleHistory";

/// Who joined and left the groups that could nominate, each change once, the Kotlin backend's `RoleHistoryDataSource`
#[derive(Clone)]
pub struct RoleHistoryStore {
    database: Database,
    collection: Collection<Document>,
}

pub fn to_document(change: &RoleChange) -> Document {
    doc! {
        "_id": change.key(),
        "userId": change.user_id.to_string(),
        "username": &*change.username,
        "group": change.group.as_str(),
        "kind": change.kind.as_str(),
        "at": change.at.to_string(),
        "gamemodes": field::names(change.gamemodes.iter()),
        "source": change.source.as_str(),
    }
}

pub fn from_document(document: &Document) -> Result<RoleChange> {
    Ok(RoleChange {
        user_id: field::id(document, "userId")?,
        username: field::string(document, "username")?.into(),
        group: field::named(document, "group")?,
        kind: field::named(document, "kind")?,
        at: field::named(document, "at")?,
        gamemodes: field::parsed_list(document, "gamemodes")?.into_boxed_slice(),
        source: field::named(document, "source")?,
    })
}

impl RoleHistoryStore {
    pub fn new(database: &Database) -> Self {
        RoleHistoryStore {
            database: database.clone(),
            collection: database.collection(COLLECTION),
        }
    }

    pub async fn list(&self) -> Result<Vec<RoleChange>> {
        field::all(&self.collection)
            .await?
            .iter()
            .map(from_document)
            .collect()
    }

    /// Stores the changes that aren't known yet. Returns how many those were. Of the same change twice, the last counts.
    pub async fn save_all(&self, changes: &[RoleChange]) -> Result<usize> {
        // In the order they first came, with the last of each, like Kotlin's associateBy
        let mut order = Vec::new();
        let mut unique: HashMap<String, &RoleChange> = HashMap::new();
        for change in changes {
            let key = change.key();
            if unique.insert(key.clone(), change).is_none() {
                order.push(key);
            }
        }

        let mut known = HashSet::new();
        for keys in order.chunks(BATCH_SIZE) {
            let keys: Vec<Bson> = keys.iter().map(|key| Bson::String(key.clone())).collect();
            let cursor = self
                .collection
                .find(doc! { "_id": { "$in": keys } })
                .projection(doc! { "_id": 1 })
                .await?;
            for document in field::collect(cursor).await? {
                known.insert(field::string(&document, "_id")?.to_owned());
            }
        }

        let added: Vec<&RoleChange> = order
            .iter()
            .filter(|key| !known.contains(*key))
            .map(|key| unique[key])
            .collect();
        for batch in added.chunks(BATCH_SIZE) {
            field::replace_all(
                &self.database,
                COLLECTION,
                batch.iter().map(|change| to_document(change)).collect(),
            )
            .await?;
        }
        Ok(added.len())
    }
}
