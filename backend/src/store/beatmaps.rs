use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mongodb::bson::{Document, doc};
use mongodb::{Collection, Database};
use parking_lot::{Mutex, RwLock};

use super::document::{self as field, BATCH_SIZE};
use super::stored_beatmap::{self, normalize};
use super::{ChangeLog, Result, StoreError};
use crate::model::{Beatmap, Id, PageLimit};

pub const COLLECTION: &str = "beatmaps2";
pub const MIGRATIONS: &str = "migrations";

/// Every beatmap, kept in memory, the Kotlin backend's `BeatmapDataSource`. MongoDB is only used to store them, so there can
/// only be a single running backend.
///
/// Shared by everything as an `Arc<BeatmapStore>`, see the [module](super) on how readers and writers share it.
pub struct BeatmapStore {
    database: Database,
    collection: Collection<Document>,
    beatmaps: RwLock<HashMap<Id, Arc<Beatmap>>>,
    /// Held while a change is stored, so changes happen one at a time
    writing: tokio::sync::Mutex<()>,
    sorted: Mutex<Option<Sorted>>,
    changes: ChangeLog,
}

/// Every beatmap in the order the planner shows them, kept until one changes, as sorting all of the history takes a while
struct Sorted {
    version: u64,
    beatmaps: Arc<[Arc<Beatmap>]>,
}

/// Status, then the latest update first, then the id as text
fn order(a: &Arc<Beatmap>, b: &Arc<Beatmap>) -> Ordering {
    a.status
        .priority()
        .cmp(&b.status.priority())
        .then_with(|| b.date_updated.cmp(&a.date_updated))
        .then_with(|| a.osu_id.cmp(&b.osu_id))
}

impl BeatmapStore {
    /// Reads every beatmap of `beatmaps2`. A beatmap that can't be read is left out and logged, as in the Kotlin backend.
    ///
    /// Like the Kotlin backend without `beatmaps.keep-old`, the old collection `beatmaps` is never used again once `migrations`
    /// says `beatmaps2` is in use, and marked outdated, so a Kotlin backend started with `keep-old` doesn't go back to it. The
    /// migration itself isn't ported: production has migrated.
    pub async fn load(database: &Database) -> Result<Self> {
        let migrations = database.collection::<Document>(MIGRATIONS);
        match migrations.find_one(doc! { "_id": COLLECTION }).await? {
            None => tracing::error!(
                "There is no migration of the beatmaps to {COLLECTION}, which the Kotlin backend needs before it stops using the old \
                 collection. Using {COLLECTION} anyway."
            ),
            Some(migration) if !field::boolean(&migration, "oldIsOutdated", false)? => {
                migrations
                    .update_one(
                        doc! { "_id": COLLECTION },
                        doc! { "$set": { "oldIsOutdated": true } },
                    )
                    .await?;
            }
            Some(_) => {}
        }

        let collection = database.collection::<Document>(COLLECTION);
        let mut cursor = collection.find(doc! {}).await?;
        let mut beatmaps = HashMap::new();
        while cursor.advance().await? {
            let document: Document = cursor.deserialize_current()?;
            match stored_beatmap::from_document(&document) {
                Ok(beatmap) => {
                    beatmaps.insert(beatmap.osu_id.clone(), Arc::new(beatmap));
                }
                Err(error) => {
                    tracing::error!("Unable to read beatmap {:?}: {error}", document.get("_id"))
                }
            }
        }
        beatmaps.shrink_to_fit();
        tracing::info!("Loaded {} beatmaps", beatmaps.len());

        Ok(BeatmapStore {
            database: database.clone(),
            collection,
            beatmaps: RwLock::new(beatmaps),
            writing: tokio::sync::Mutex::new(()),
            sorted: Mutex::new(None),
            changes: ChangeLog::new(),
        })
    }

    /// What changed when, for the feeds
    pub fn changes(&self) -> &ChangeLog {
        &self.changes
    }

    pub fn find_by_id(&self, id: &Id) -> Option<Arc<Beatmap>> {
        self.beatmaps.read().get(id).cloned()
    }

    pub fn len(&self) -> usize {
        self.beatmaps.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every beatmap, in no particular order
    pub fn list(&self) -> Vec<Arc<Beatmap>> {
        self.beatmaps.read().values().cloned().collect()
    }

    pub fn count(&self, filter: impl Fn(&Beatmap) -> bool) -> usize {
        self.beatmaps
            .read()
            .values()
            .filter(|beatmap| filter(beatmap))
            .count()
    }

    /// Every beatmap in the order the planner shows them: by status, the latest update first, then by id. Sorted once until
    /// something changes.
    pub fn sorted(&self) -> Arc<[Arc<Beatmap>]> {
        // Read first, what changes while sorting makes the next one sort again
        let version = self.changes.version();
        if let Some(sorted) = &*self.sorted.lock()
            && sorted.version == version
        {
            return sorted.beatmaps.clone();
        }

        let mut beatmaps = self.list();
        beatmaps.sort_unstable_by(order);
        let beatmaps: Arc<[Arc<Beatmap>]> = beatmaps.into();
        *self.sorted.lock() = Some(Sorted {
            version,
            beatmaps: beatmaps.clone(),
        });
        beatmaps
    }

    /// Those the filter accepts, in the order the planner shows them
    pub fn find_all(&self, filter: impl Fn(&Beatmap) -> bool) -> Vec<Arc<Beatmap>> {
        self.sorted()
            .iter()
            .filter(|beatmap| filter(beatmap))
            .cloned()
            .collect()
    }

    /// The `from`th until the `to`th of those the filter accepts, in the order the planner shows them. Stops once it has them,
    /// so the first pages don't go through everything.
    pub fn find_range(
        &self,
        filter: impl Fn(&Beatmap) -> bool,
        from: i64,
        to: i64,
    ) -> Vec<Arc<Beatmap>> {
        let from = from.max(0);
        let amount = usize::try_from((to - from).max(0)).unwrap_or(usize::MAX);
        self.sorted()
            .iter()
            .filter(|beatmap| filter(beatmap))
            .skip(usize::try_from(from).unwrap_or(usize::MAX))
            .take(amount)
            .cloned()
            .collect()
    }

    /// A page of those the filter accepts, the first page is 1. Pages before it are the first page.
    pub fn find_page(
        &self,
        filter: impl Fn(&Beatmap) -> bool,
        page: i64,
        limit: PageLimit,
    ) -> Vec<Arc<Beatmap>> {
        let size = limit.size() as i64;
        let from = size * (page.max(1) - 1);
        self.find_range(filter, from, from + size)
    }

    /// Adds a beatmap that must not exist yet. Adding a beatmap for real uses [`BeatmapStore::insert_if_missing`].
    pub async fn insert_one(&self, beatmap: Beatmap) -> Result<Arc<Beatmap>> {
        let _writing = self.writing.lock().await;
        if self.find_by_id(&beatmap.osu_id).is_some() {
            return Err(StoreError::Exists(format!(
                "Beatmap {} already exists",
                beatmap.osu_id
            )));
        }
        self.store(beatmap).await
    }

    /// [`BeatmapStore::insert_one`] for each
    pub async fn insert_many(&self, beatmaps: impl IntoIterator<Item = Beatmap>) -> Result<()> {
        for beatmap in beatmaps {
            self.insert_one(beatmap).await?;
        }
        Ok(())
    }

    /// `None` when it was added, otherwise the beatmap someone else added first
    pub async fn insert_if_missing(&self, beatmap: Beatmap) -> Result<Option<Arc<Beatmap>>> {
        let _writing = self.writing.lock().await;
        if let Some(existing) = self.find_by_id(&beatmap.osu_id) {
            return Ok(Some(existing));
        }
        self.store(beatmap).await?;
        Ok(None)
    }

    /// Adds many at once, like an import, in batches so others can change beatmaps in between. Returns the beatmaps that were
    /// added, the others were known already. Of the same id twice, the first counts.
    pub async fn insert_all_missing(&self, beatmaps: Vec<Beatmap>) -> Result<Vec<Arc<Beatmap>>> {
        let mut added = Vec::new();
        let mut beatmaps = beatmaps.into_iter().peekable();
        while beatmaps.peek().is_some() {
            let batch: Vec<Beatmap> = beatmaps.by_ref().take(BATCH_SIZE).collect();
            added.extend(self.insert_batch(batch).await?);
        }
        Ok(added)
    }

    async fn insert_batch(&self, batch: Vec<Beatmap>) -> Result<Vec<Arc<Beatmap>>> {
        let _writing = self.writing.lock().await;
        let mut seen = HashSet::new();
        let missing: Vec<Beatmap> = {
            let known = self.beatmaps.read();
            batch
                .into_iter()
                .filter(|beatmap| {
                    !known.contains_key(&beatmap.osu_id) && seen.insert(beatmap.osu_id.clone())
                })
                .map(normalize)
                .collect()
        };
        if missing.is_empty() {
            return Ok(Vec::new());
        }

        let documents = missing.iter().map(stored_beatmap::to_document).collect();
        field::replace_all(&self.database, COLLECTION, documents).await?;

        let missing: Vec<Arc<Beatmap>> = missing.into_iter().map(Arc::new).collect();
        self.beatmaps.write().extend(
            missing
                .iter()
                .map(|beatmap| (beatmap.osu_id.clone(), beatmap.clone())),
        );
        for beatmap in &missing {
            self.changes.mark(&beatmap.osu_id, beatmap.is_in_progress());
        }
        Ok(missing)
    }

    /// Replaces a beatmap, or adds it. Only visible to others once it is stored. Storing the beatmap as it is writes nothing.
    pub async fn update(&self, beatmap: Beatmap) -> Result<Arc<Beatmap>> {
        let _writing = self.writing.lock().await;
        self.store(beatmap).await
    }

    /// Changes the current version of a beatmap, nobody else can change it in between. So `change` has to be quick.
    ///
    /// `change` returns `None` when nothing has to be changed. Returns the changed beatmap, or `None` when it doesn't exist or
    /// nothing changed. A change that only moves the time of the last change changes nothing either: it isn't stored and wakes
    /// nobody (the Kotlin backend stores it, see "Kotlin quirks" 3 in `docs/rust-rewrite.md`).
    pub async fn modify(
        &self,
        id: &Id,
        change: impl FnOnce(&Beatmap) -> Option<Beatmap>,
    ) -> Result<Option<Arc<Beatmap>>> {
        let _writing = self.writing.lock().await;
        let Some(current) = self.find_by_id(id) else {
            return Ok(None);
        };
        let Some(changed) = change(&current) else {
            return Ok(None);
        };
        let changed = normalize(changed);
        if changed.same_apart_from_update(&current) {
            return Ok(None);
        }
        self.store(changed).await.map(Some)
    }

    /// Like [`BeatmapStore::modify`], but a new time of the last change counts as a change, for when that time is news itself,
    /// like osu!'s `last_updated` after the mapper updated the beatmap. Only a beatmap changed into what it is already is not
    /// stored and wakes nobody.
    pub async fn modify_exactly(
        &self,
        id: &Id,
        change: impl FnOnce(&Beatmap) -> Option<Beatmap>,
    ) -> Result<Option<Arc<Beatmap>>> {
        let _writing = self.writing.lock().await;
        let Some(current) = self.find_by_id(id) else {
            return Ok(None);
        };
        let Some(changed) = change(&current) else {
            return Ok(None);
        };
        let changed = normalize(changed);
        if changed == *current {
            return Ok(None);
        }
        self.store(changed).await.map(Some)
    }

    /// Whether it existed
    pub async fn delete_by_id(&self, id: &Id) -> Result<bool> {
        let _writing = self.writing.lock().await;
        // Also when it isn't known, it may be a beatmap that couldn't be read
        self.collection
            .delete_one(doc! { "_id": id.to_stored() })
            .await?;
        let deleted = self.beatmaps.write().remove(id);
        if let Some(deleted) = &deleted {
            self.changes.mark(id, deleted.is_in_progress());
        }
        Ok(deleted.is_some())
    }

    /// Stores and shows a beatmap, while `writing` is held
    async fn store(&self, beatmap: Beatmap) -> Result<Arc<Beatmap>> {
        let beatmap = normalize(beatmap);
        let before = self.find_by_id(&beatmap.osu_id);
        if let Some(before) = &before
            && **before == beatmap
        {
            return Ok(before.clone());
        }

        let document = stored_beatmap::to_document(&beatmap);
        self.collection
            .replace_one(doc! { "_id": beatmap.osu_id.to_stored() }, document)
            .upsert(true)
            .await?;

        let beatmap = Arc::new(beatmap);
        self.beatmaps
            .write()
            .insert(beatmap.osu_id.clone(), beatmap.clone());
        let for_planner =
            before.is_some_and(|before| before.is_in_progress()) || beatmap.is_in_progress();
        self.changes.mark(&beatmap.osu_id, for_planner);
        Ok(beatmap)
    }
}
