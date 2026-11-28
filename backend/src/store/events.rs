use std::collections::HashSet;

use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Bson, Document, doc};
use mongodb::{Collection, IndexModel};

use super::Result;
use super::document::{self as field, BATCH_SIZE};
use crate::model::{BeatmapEvent, BeatmapStatus, Id, Time};

pub const COLLECTION: &str = "beatmapEvents";

/// The history of the beatmaps, the Kotlin backend's `BeatmapEventDataSource`. Read from MongoDB when asked, as there are tens of
/// thousands and they're rarely looked at.
#[derive(Clone)]
pub struct BeatmapEventStore {
    collection: Collection<Document>,
}

/// Every field, with `null` for what an event doesn't have, as the Kotlin backend stores them. The `_id` comes first, as the
/// Java driver puts it.
pub fn to_document(event: &BeatmapEvent) -> Document {
    doc! {
        "_id": ObjectId::new(),
        "beatmapId": event.beatmap_id.to_string(),
        "type": event.kind.as_str(),
        "at": event.at.to_bson(),
        "userId": field::text_or_null(event.user_id.as_ref()),
        "gamemodes": field::names(event.gamemodes.iter()),
        "nominatorId": field::text_or_null(event.nominator_id.as_ref()),
        "oldNominatorId": field::text_or_null(event.old_nominator_id.as_ref()),
        "status": field::text_or_null(event.status),
        "osuEvent": field::text_or_null(event.osu_event),
    }
}

pub fn from_document(document: &Document) -> Result<BeatmapEvent> {
    Ok(BeatmapEvent {
        beatmap_id: field::id(document, "beatmapId")?,
        kind: field::named(document, "type")?,
        at: field::time(document, "at")?,
        user_id: field::optional_id(document, "userId")?,
        gamemodes: field::parsed_list(document, "gamemodes")?,
        nominator_id: field::optional_id(document, "nominatorId")?,
        old_nominator_id: field::optional_id(document, "oldNominatorId")?,
        status: field::optional_named(document, "status")?,
        osu_event: field::optional_named(document, "osuEvent")?,
    })
}

impl BeatmapEventStore {
    /// Makes sure the indexes exist, as the Kotlin backend does when it starts: by beatmap, and by status for the weekly summary,
    /// which asks what reached a status lately among tens of thousands of events. Both newest first.
    pub async fn new(database: &mongodb::Database) -> Result<Self> {
        let collection = database.collection::<Document>(COLLECTION);
        for keys in [
            doc! { "beatmapId": 1, "at": -1 },
            doc! { "status": 1, "at": -1 },
        ] {
            collection
                .create_index(IndexModel::builder().keys(keys).build())
                .await?;
        }
        Ok(BeatmapEventStore { collection })
    }

    pub async fn list(&self) -> Result<Vec<BeatmapEvent>> {
        field::all(&self.collection)
            .await?
            .iter()
            .map(from_document)
            .collect()
    }

    pub async fn insert(&self, event: &BeatmapEvent) -> Result<()> {
        self.collection.insert_one(to_document(event)).await?;
        Ok(())
    }

    pub async fn insert_all(&self, events: &[BeatmapEvent]) -> Result<()> {
        for batch in events.chunks(BATCH_SIZE) {
            self.collection
                .insert_many(batch.iter().map(to_document))
                .await?;
        }
        Ok(())
    }

    /// Everything that happened to these beatmaps, oldest first, in batches of 500 beatmaps one after the other as the Kotlin
    /// backend reads them
    pub async fn find_all_of(&self, beatmap_ids: &[Id]) -> Result<Vec<BeatmapEvent>> {
        let mut events = Vec::new();
        for batch in beatmap_ids.chunks(BATCH_SIZE) {
            let ids: Vec<Bson> = batch
                .iter()
                .map(|id| Bson::String(id.to_string()))
                .collect();
            let cursor = self
                .collection
                .find(doc! { "beatmapId": { "$in": ids } })
                .sort(doc! { "at": 1, "_id": 1 })
                .await?;
            for document in field::collect(cursor).await? {
                events.push(from_document(&document)?);
            }
        }
        Ok(events)
    }

    /// Newest first, what happened at the same moment the last recorded first
    pub async fn find_newest(&self, beatmap_id: &Id, limit: i64) -> Result<Vec<BeatmapEvent>> {
        let cursor = self
            .collection
            .find(doc! { "beatmapId": beatmap_id.to_string() })
            .sort(doc! { "at": -1, "_id": -1 })
            .limit(limit)
            .await?;
        field::collect(cursor)
            .await?
            .iter()
            .map(from_document)
            .collect()
    }

    /// The ids of the beatmaps that got this status since then, by any kind of event
    pub async fn find_beatmaps_reaching(
        &self,
        status: BeatmapStatus,
        since: Time,
    ) -> Result<HashSet<Id>> {
        let cursor = self
            .collection
            .find(doc! { "status": status.as_str(), "at": { "$gte": since.to_bson() } })
            .projection(doc! { "beatmapId": 1 })
            .await?;
        field::collect(cursor)
            .await?
            .iter()
            .map(|document| field::id(document, "beatmapId"))
            .collect()
    }
}
