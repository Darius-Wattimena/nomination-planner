use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Document, doc};
use mongodb::{Collection, Database};
use parking_lot::RwLock;

use super::Result;
use super::document as field;
use crate::model::Gamemode;

pub const COLLECTION: &str = "discord";

/// A Discord channel that follows the changes of beatmaps (the Kotlin backend's `DiscordEventListener`)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscordEventListener {
    /// The id of the Discord server
    pub guild_id: String,
    /// The id of the channel the changes are posted in
    pub channel_id: String,
    /// Only the changes of this gamemode, all of them when `None`
    pub gamemode: Option<Gamemode>,
    /// Should only be true for the testing Discord server
    pub confidential: bool,
}

/// What replacing a listener did, as MongoDB tells
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplaceResult {
    pub matched: u64,
    pub modified: u64,
}

/// The channels that follow beatmaps, kept in memory, the storage of the Kotlin backend's `DiscordEventListenerDataSource`. Read
/// by those sending messages while a slash command changes it, so behind a lock that's only held to copy or change the list.
pub struct DiscordListenerStore {
    collection: Collection<Document>,
    listeners: RwLock<Vec<DiscordEventListener>>,
}

/// Without an `_id`, MongoDB adds or keeps it
fn to_document(listener: &DiscordEventListener) -> Document {
    doc! {
        "guildId": &listener.guild_id,
        "channelId": &listener.channel_id,
        "gamemode": field::text_or_null(listener.gamemode),
        "confidential": listener.confidential,
    }
}

fn from_document(document: &Document) -> Result<DiscordEventListener> {
    Ok(DiscordEventListener {
        guild_id: field::string(document, "guildId")?.to_owned(),
        channel_id: field::string(document, "channelId")?.to_owned(),
        gamemode: field::optional_named(document, "gamemode")?,
        confidential: field::boolean(document, "confidential", false)?,
    })
}

fn same_channel(listener: &DiscordEventListener) -> Document {
    doc! { "guildId": &listener.guild_id, "channelId": &listener.channel_id }
}

impl DiscordListenerStore {
    pub async fn load(database: &Database) -> Result<Self> {
        let collection = database.collection::<Document>(COLLECTION);
        let listeners = field::all(&collection)
            .await?
            .iter()
            .map(from_document)
            .collect::<Result<_>>()?;
        Ok(DiscordListenerStore {
            collection,
            listeners: RwLock::new(listeners),
        })
    }

    /// Every listener, in the order they were added
    pub fn listeners(&self) -> Vec<DiscordEventListener> {
        self.listeners.read().clone()
    }

    pub fn find_by_guild_id(&self, guild_id: &str) -> Vec<DiscordEventListener> {
        self.listeners
            .read()
            .iter()
            .filter(|it| it.guild_id == guild_id)
            .cloned()
            .collect()
    }

    pub fn find_by_guild_id_and_channel_id(
        &self,
        guild_id: &str,
        channel_id: &str,
    ) -> Option<DiscordEventListener> {
        self.listeners
            .read()
            .iter()
            .find(|it| it.guild_id == guild_id && it.channel_id == channel_id)
            .cloned()
    }

    pub async fn create(&self, listener: DiscordEventListener) -> Result<()> {
        // The _id first, as the Java driver puts it
        let mut document = doc! { "_id": ObjectId::new() };
        document.extend(to_document(&listener));
        self.listeners.write().push(listener);
        self.collection.insert_one(document).await?;
        Ok(())
    }

    /// Replaces the listener of the same channel. Replacing it by the same counts as modified, as in the Kotlin backend, which
    /// the `/planner register` command relies on.
    pub async fn replace(
        &self,
        old: &DiscordEventListener,
        new: DiscordEventListener,
    ) -> Result<ReplaceResult> {
        let document = to_document(&new);
        {
            let mut listeners = self.listeners.write();
            if let Some(at) = listeners.iter().position(|it| it == old) {
                listeners.remove(at);
            }
            listeners.push(new);
        }
        let result = self
            .collection
            .replace_one(same_channel(old), document)
            .await?;
        Ok(ReplaceResult {
            matched: result.matched_count,
            modified: result.modified_count,
        })
    }

    /// How many were removed from MongoDB
    pub async fn remove(&self, listener: &DiscordEventListener) -> Result<u64> {
        {
            let mut listeners = self.listeners.write();
            if let Some(at) = listeners.iter().position(|it| it == listener) {
                listeners.remove(at);
            }
        }
        Ok(self
            .collection
            .delete_one(same_channel(listener))
            .await?
            .deleted_count)
    }
}
