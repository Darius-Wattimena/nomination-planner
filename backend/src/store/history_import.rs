use mongodb::bson::{Bson, Document, doc};
use mongodb::{Collection, Database, IndexModel};

use super::document::{self as field, BATCH_SIZE};
use super::{Result, StoreError};
use crate::model::{Date, Gamemode, Id, Time, named_enum};

/// How far the import of the ranked history got, so it continues there after a restart, and what it couldn't be sure of, the
/// Kotlin backend's `HistoryImportDataSource`
#[derive(Clone)]
pub struct HistoryImportStore {
    database: Database,
    progress: Collection<Document>,
    guesses: Collection<Document>,
    nominations: Collection<Document>,
    confirmed: Collection<Document>,
    resolved: Collection<Document>,
}

const RESOLVED: &str = "historyResolved";
const CONFIRMED: &str = "historyNominatorModes";
const PROGRESS: &str = "historyImport";
const GUESSES: &str = "historyGuesses";
const NOMINATIONS: &str = "historyNominations";
/// The `_id` of the progress
const ID: &str = "ranked";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// The first day the current search of osu! starts at, `None` for the oldest ranked beatmap
    pub since: Option<Date>,
    /// Where the current search of osu! continues, `None` at its start
    pub cursor: Option<String>,
    /// Pages read of the current search, osu! stops after 10,000 results
    pub pages: i32,
    /// Every ranked beatmap of osu! was seen
    pub done: bool,
    pub seen: i32,
    pub imported: i32,
    /// The first day of which osu! wasn't asked for the nominations yet, `None` before it starts
    pub nominations_from: Option<Date>,
    /// Every nomination of osu! until the day the beatmaps are looked at was read
    pub nominations_done: bool,
    /// Beatmap sets osu! was asked about on their own, as their nominations didn't tell enough
    pub asked_about: i32,
    /// Beatmap sets of which the nominations were compared with what osu! tells of the beatmap set itself
    pub checked: i32,
    /// Those where the two didn't agree, which shows whether the nominations can be trusted
    pub disagreed: i32,
}

named_enum! {
    pub enum NominationKind {
        Nominate = "Nominate",
        /// Takes away every nomination before it, like a disqualification
        Reset = "Reset",
    }
}

/// A nomination, reset or disqualification of a beatmap set, as osu! keeps them since 2008
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NominationEvent {
    /// The id of osu!'s event
    pub id: i64,
    pub beatmapset_id: Id,
    pub kind: NominationKind,
    pub at: Time,
    pub user_id: Option<Id>,
    /// The gamemodes of a nomination, when osu! kept them, by osu!'s names
    pub modes: Option<Vec<String>>,
}

/// The gamemodes the import worked out for an old ranked beatmap with several gamemodes (the Kotlin backend's `HistoryGuess`)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryGuess {
    pub beatmap_id: Id,
    /// The gamemodes of its difficulties
    pub modes: Vec<Gamemode>,
    /// The gamemode that needed the most nominations, or had the most difficulties
    pub main: Gamemode,
    /// The nominators osu! does know the gamemodes of, in the order they're stored
    pub certain: Vec<(Id, Vec<Gamemode>)>,
    /// The nominators osu! doesn't know the gamemodes of, in its order
    pub unknown: Vec<Id>,
    pub year: i32,
}

fn date_or_null(date: Option<Date>) -> Bson {
    field::text_or_null(date)
}

impl HistoryImportStore {
    /// Makes sure the nominations can be found by beatmap set
    pub async fn new(database: &Database) -> Result<Self> {
        let nominations = database.collection::<Document>(NOMINATIONS);
        nominations
            .create_index(
                IndexModel::builder()
                    .keys(doc! { "beatmapsetId": 1 })
                    .build(),
            )
            .await?;
        Ok(HistoryImportStore {
            database: database.clone(),
            progress: database.collection(PROGRESS),
            guesses: database.collection(GUESSES),
            nominations,
            confirmed: database.collection(CONFIRMED),
            resolved: database.collection(RESOLVED),
        })
    }

    /// The gamemodes the NAT confirmed a nominator nominated, of the beatmaps from before osu! kept it
    pub async fn find_confirmed_modes(&self) -> Result<Vec<(Id, Vec<Gamemode>)>> {
        field::all(&self.confirmed)
            .await?
            .iter()
            .map(|document| {
                Ok((
                    field::id(document, "_id")?,
                    field::parsed_list(document, "gamemodes")?,
                ))
            })
            .collect()
    }

    pub async fn save_confirmed_modes(&self, user_id: &Id, gamemodes: &[Gamemode]) -> Result<()> {
        self.confirmed
            .replace_one(
                doc! { "_id": user_id.to_string() },
                doc! { "_id": user_id.to_string(), "gamemodes": field::names(gamemodes.iter()) },
            )
            .upsert(true)
            .await?;
        Ok(())
    }

    /// Who the NAT set as the nominators of each gamemode of the beatmaps they set by hand, to carry over to other planners
    pub async fn find_resolved(&self) -> Result<Vec<(Id, Vec<(Gamemode, Vec<Id>)>)>> {
        field::all(&self.resolved)
            .await?
            .iter()
            .map(|document| {
                let gamemodes = match document.get("gamemodes") {
                    Some(Bson::Document(gamemodes)) => gamemodes
                        .keys()
                        .map(|mode| {
                            Ok((
                                mode.parse().map_err(|_| {
                                    StoreError::Document(format!("Not a gamemode: {mode}"))
                                })?,
                                field::parsed_list(gamemodes, mode)?,
                            ))
                        })
                        .collect::<Result<_>>()?,
                    _ => Vec::new(),
                };
                Ok((field::id(document, "_id")?, gamemodes))
            })
            .collect()
    }

    pub async fn save_resolved(
        &self,
        beatmap_id: &Id,
        gamemodes: &[(Gamemode, Vec<Id>)],
    ) -> Result<()> {
        let mut modes = Document::new();
        for (mode, users) in gamemodes {
            modes.insert(mode.as_str(), field::names(users.iter()));
        }
        self.resolved
            .replace_one(
                doc! { "_id": beatmap_id.to_string() },
                doc! { "_id": beatmap_id.to_string(), "gamemodes": modes },
            )
            .upsert(true)
            .await?;
        Ok(())
    }

    /// Where it is, the start when it never ran
    pub async fn find_progress(&self) -> Result<Progress> {
        let Some(document) = self.progress.find_one(doc! { "_id": ID }).await? else {
            return Ok(Progress::default());
        };
        Ok(Progress {
            since: field::optional_named(&document, "since")?,
            cursor: field::optional_string(&document, "cursor")?.map(str::to_owned),
            pages: field::int(&document, "pages", 0)?,
            done: field::boolean(&document, "done", false)?,
            seen: field::int(&document, "seen", 0)?,
            imported: field::int(&document, "imported", 0)?,
            nominations_from: field::optional_named(&document, "nominationsFrom")?,
            nominations_done: field::boolean(&document, "nominationsDone", false)?,
            asked_about: field::int(&document, "askedAbout", 0)?,
            checked: field::int(&document, "checked", 0)?,
            disagreed: field::int(&document, "disagreed", 0)?,
        })
    }

    pub async fn save_progress(&self, progress: &Progress) -> Result<()> {
        let document = doc! {
            "_id": ID,
            "since": date_or_null(progress.since),
            "cursor": field::text_or_null(progress.cursor.as_ref()),
            "pages": progress.pages,
            "done": progress.done,
            "seen": progress.seen,
            "imported": progress.imported,
            "nominationsFrom": date_or_null(progress.nominations_from),
            "nominationsDone": progress.nominations_done,
            "askedAbout": progress.asked_about,
            "checked": progress.checked,
            "disagreed": progress.disagreed,
        };
        self.progress
            .replace_one(doc! { "_id": ID }, document)
            .upsert(true)
            .await?;
        Ok(())
    }

    pub async fn save_nominations(&self, events: &[NominationEvent]) -> Result<()> {
        for batch in events.chunks(BATCH_SIZE) {
            let documents = batch
                .iter()
                .map(|event| {
                    doc! {
                        "_id": event.id,
                        "beatmapsetId": event.beatmapset_id.to_string(),
                        "kind": event.kind.as_str(),
                        "at": event.at.to_bson(),
                        "userId": field::text_or_null(event.user_id.as_ref()),
                        "modes": event.modes.as_ref().map_or(Bson::Null, |modes| field::names(modes.iter())),
                    }
                })
                .collect();
            field::replace_all(&self.database, NOMINATIONS, documents).await?;
        }
        Ok(())
    }

    pub async fn find_nominations(&self, beatmapset_id: &Id) -> Result<Vec<NominationEvent>> {
        let cursor = self
            .nominations
            .find(doc! { "beatmapsetId": beatmapset_id.to_string() })
            .await?;
        field::collect(cursor)
            .await?
            .iter()
            .map(|document| {
                Ok(NominationEvent {
                    id: field::optional_long(document, "_id")?.ok_or_else(|| {
                        StoreError::Document(format!(
                            "A nomination without a number as id: {document}"
                        ))
                    })?,
                    beatmapset_id: field::id(document, "beatmapsetId")?,
                    kind: field::named(document, "kind")?,
                    at: field::time(document, "at")?,
                    user_id: field::optional_id(document, "userId")?,
                    modes: field::optional_parsed_list(document, "modes")?,
                })
            })
            .collect()
    }

    pub async fn save_guess(&self, guess: &HistoryGuess) -> Result<()> {
        let mut certain = Document::new();
        for (user, modes) in &guess.certain {
            certain.insert(user.to_string(), field::names(modes.iter()));
        }
        let document = doc! {
            "_id": guess.beatmap_id.to_string(),
            "modes": field::names(guess.modes.iter()),
            "main": guess.main.as_str(),
            "certain": certain,
            "unknown": field::names(guess.unknown.iter()),
            "year": guess.year,
        };
        self.guesses
            .replace_one(doc! { "_id": guess.beatmap_id.to_string() }, document)
            .upsert(true)
            .await?;
        Ok(())
    }

    pub async fn find_guesses(&self) -> Result<Vec<HistoryGuess>> {
        field::all(&self.guesses)
            .await?
            .iter()
            .map(|document| {
                let certain = match document.get("certain") {
                    Some(Bson::Document(certain)) => certain
                        .keys()
                        .map(|user| {
                            Ok((Id::from(user.as_str()), field::parsed_list(certain, user)?))
                        })
                        .collect::<Result<_>>()?,
                    _ => Vec::new(),
                };
                Ok(HistoryGuess {
                    beatmap_id: field::id(document, "_id")?,
                    modes: field::parsed_list(document, "modes")?,
                    main: field::named(document, "main")?,
                    certain,
                    unknown: field::parsed_list(document, "unknown")?,
                    year: field::optional_int(document, "year")?.ok_or_else(|| {
                        StoreError::Document(format!("A guess without a year: {document}"))
                    })?,
                })
            })
            .collect()
    }
}
