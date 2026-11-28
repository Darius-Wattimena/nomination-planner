use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mongodb::bson::{Bson, Document, doc};
use mongodb::{Collection, Database};
use parking_lot::RwLock;

use super::document::{self as field, BATCH_SIZE};
use super::{ChangeLog, Result};
use crate::model::{User, UserGamemode};

pub const COLLECTION: &str = "users";

/// Everybody the planner knows, kept in memory, the Kotlin backend's `UserDataSource`.
///
/// Shared by everything as an `Arc<UserStore>`, see the [module](super) on how readers and writers share it. Saving a user as
/// they are already writes nothing and marks nothing, so a sync that finds nothing new wakes nobody.
pub struct UserStore {
    database: Database,
    collection: Collection<Document>,
    users: RwLock<HashMap<crate::model::Id, Arc<User>>>,
    writing: tokio::sync::Mutex<()>,
    changes: ChangeLog,
}

pub fn to_document(user: &User) -> Document {
    let gamemodes: Vec<Document> = user
        .gamemodes
        .iter()
        .map(|it| doc! { "gamemode": it.gamemode.as_str(), "role": it.role.as_str() })
        .collect();
    let mut document = doc! {
        "_id": user.osu_id.to_string(),
        "username": &*user.username,
        "gamemodes": gamemodes,
        "restricted": user.restricted.map_or(Bson::Null, Bson::Boolean),
    };
    // Only for the few who chose modes themselves
    if let Some(interests) = &user.interests {
        document.insert("interests", field::names(interests.iter()));
    }
    document
}

pub fn from_document(document: &Document) -> Result<User> {
    Ok(User {
        osu_id: field::id(document, "_id")?,
        username: field::string(document, "username")?.into(),
        gamemodes: field::documents(document, "gamemodes")?
            .map(|it| {
                let it = it?;
                Ok(UserGamemode::new(
                    field::named(it, "gamemode")?,
                    field::named(it, "role")?,
                ))
            })
            .collect::<Result<_>>()?,
        restricted: field::optional_boolean(document, "restricted")?,
        interests: field::optional_parsed_list(document, "interests")?.map(Vec::into_boxed_slice),
    })
}

impl UserStore {
    /// Reads every user. One that can't be read is left out and logged.
    pub async fn load(database: &Database) -> Result<Self> {
        let collection = database.collection::<Document>(COLLECTION);
        let mut users = HashMap::new();
        for document in field::all(&collection).await? {
            match from_document(&document) {
                Ok(user) => {
                    users.insert(user.osu_id.clone(), Arc::new(user));
                }
                Err(error) => {
                    tracing::error!("Unable to read user {:?}: {error}", document.get("_id"))
                }
            }
        }
        users.shrink_to_fit();
        tracing::info!("Loaded {} users", users.len());

        Ok(UserStore {
            database: database.clone(),
            collection,
            users: RwLock::new(users),
            writing: tokio::sync::Mutex::new(()),
            changes: ChangeLog::new(),
        })
    }

    /// What changed when, for the feeds
    pub fn changes(&self) -> &ChangeLog {
        &self.changes
    }

    /// The users as stored, read from the database
    pub async fn list_stored(&self) -> Result<Vec<User>> {
        field::all(&self.collection)
            .await?
            .iter()
            .map(from_document)
            .collect()
    }

    /// Everybody who is known, as it is at this moment
    pub fn all_users(&self) -> Vec<Arc<User>> {
        self.users.read().values().cloned().collect()
    }

    pub fn find_user(&self, osu_id: &crate::model::Id) -> Option<Arc<User>> {
        self.users.read().get(osu_id).cloned()
    }

    /// Knows a user without storing them. `for_planner` is false for someone the planner doesn't show, which doesn't wake those
    /// waiting for it.
    pub fn add_in_memory_user(&self, user: User, for_planner: bool) -> Arc<User> {
        let user = Arc::new(user);
        self.users.write().insert(user.osu_id.clone(), user.clone());
        self.changes.mark(&user.osu_id, for_planner);
        user
    }

    /// Only for tests, which start over with nobody known
    pub fn forget_in_memory_users(&self) {
        self.users.write().clear();
    }

    /// Stores a user, replacing who was stored
    pub async fn save_user(&self, user: User) -> Result<Arc<User>> {
        let _writing = self.writing.lock().await;
        self.store(user).await
    }

    async fn store(&self, user: User) -> Result<Arc<User>> {
        if let Some(known) = self.find_user(&user.osu_id)
            && *known == user
        {
            return Ok(known);
        }
        self.collection
            .replace_one(doc! { "_id": user.osu_id.to_string() }, to_document(&user))
            .upsert(true)
            .await?;
        Ok(self.add_in_memory_user(user, true))
    }

    /// Saves many at once, like after an import
    pub async fn save_all(&self, users: Vec<User>, for_planner: bool) -> Result<()> {
        let _writing = self.writing.lock().await;
        let changed: Vec<User> = {
            let known = self.users.read();
            users
                .into_iter()
                .filter(|user| known.get(&user.osu_id).is_none_or(|known| **known != *user))
                .collect()
        };
        self.write_all(changed, for_planner).await?;
        Ok(())
    }

    /// Saves the users that are not known yet, like of an import. Who is known stays as they are, the planner knows them better.
    /// Returns the users that were added, of the same id twice the first.
    pub async fn save_all_missing(
        &self,
        users: Vec<User>,
        for_planner: bool,
    ) -> Result<Vec<Arc<User>>> {
        let _writing = self.writing.lock().await;
        let mut seen = HashSet::new();
        let missing: Vec<User> = {
            let known = self.users.read();
            users
                .into_iter()
                .filter(|user| {
                    !known.contains_key(&user.osu_id) && seen.insert(user.osu_id.clone())
                })
                .collect()
        };
        self.write_all(missing, for_planner).await
    }

    async fn write_all(&self, users: Vec<User>, for_planner: bool) -> Result<Vec<Arc<User>>> {
        let mut saved = Vec::with_capacity(users.len());
        let mut users = users.into_iter().peekable();
        while users.peek().is_some() {
            let batch: Vec<User> = users.by_ref().take(BATCH_SIZE).collect();
            field::replace_all(
                &self.database,
                COLLECTION,
                batch.iter().map(to_document).collect(),
            )
            .await?;
            saved.extend(
                batch
                    .into_iter()
                    .map(|user| self.add_in_memory_user(user, for_planner)),
            );
        }
        Ok(saved)
    }

    /// Changes the current version of a user, nobody else can change them in between. So `change` has to be quick.
    ///
    /// `change` gets `None` for someone unknown, and returns `None` when nothing has to be saved. Returns the saved user, `None`
    /// when nothing was saved. A user changed into who they are already is returned as they are, without writing.
    pub async fn modify_user(
        &self,
        osu_id: &crate::model::Id,
        change: impl FnOnce(Option<&User>) -> Option<User>,
    ) -> Result<Option<Arc<User>>> {
        let _writing = self.writing.lock().await;
        let current = self.find_user(osu_id);
        let Some(changed) = change(current.as_deref()) else {
            return Ok(None);
        };
        self.store(changed).await.map(Some)
    }
}
