//! Moves ranked beatmaps from one planner to another, like the ranked history imported on a developer's own machine to the
//! servers. The Kotlin backend's `TransferService`.
//!
//! Only for ranked beatmaps, so nothing in progress can ever be changed by it. An export of the whole ranked history is tens of
//! megabytes, so an import reads it from a file a batch at a time instead of holding all of it. The export has the same JSON
//! as the Kotlin backend's, so exports move between the two backends both ways.

use std::collections::HashSet;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::Compression;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use parking_lot::Mutex;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedRwLockWriteGuard, RwLock, mpsc};
use tokio::task::JoinHandle;

use super::{Result, RoleHistoryService, ServiceError, UserService};
use crate::model::{Beatmap, BeatmapEvent, BeatmapStatus, Id, RoleChange, Time, User};
use crate::osu::Clock;
use crate::store::{BeatmapEventStore, BeatmapStore, StoreError, UserStore};

/// The version of the export, it changes when the shape does. The same as the Kotlin backend's.
pub const VERSION: i64 = 1;

const BATCH_SIZE: usize = 500;
const NOT_AN_EXPORT: &str = "This is not an export of the planner";

/// What is in an export, field by field as the Kotlin backend writes it
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannerExport {
    pub version: i64,
    pub exported_at: Time,
    pub beatmaps: Vec<Arc<Beatmap>>,
    pub events: Vec<BeatmapEvent>,
    pub users: Vec<Arc<User>>,
    pub role_history: Vec<RoleChange>,
}

/// What an import does, or would do
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    pub new_beatmaps: usize,
    /// Already on this planner, these stay as they are
    pub known_beatmaps: usize,
    /// Not ranked, which an import never adds
    pub not_ranked: usize,
    pub new_users: usize,
    /// Already known, these stay as they are
    pub known_users: usize,
    /// The history of the new beatmaps
    pub events: usize,
    pub role_changes: usize,
    pub exported_at: Time,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportStatus {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<ImportSummary>,
    /// Why the last import stopped, `None` when it went well
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

/// A file that can't be imported, or an import that can't start: 400 with this as the `detail`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportError(pub String);

impl ImportError {
    fn not_an_export() -> Self {
        ImportError(NOT_AN_EXPORT.to_owned())
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImportError {}

/// A file of its own in the temporary directory, deleted when dropped
#[derive(Debug)]
pub struct TempFile {
    path: PathBuf,
    file: Option<File>,
}

impl TempFile {
    pub fn new() -> io::Result<Self> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |it| it.as_nanos());
        loop {
            let path = std::env::temp_dir().join(format!(
                "import-{}-{nanos}-{}.json.gz",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(TempFile {
                        path,
                        file: Some(file),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    /// A temporary file with these bytes
    pub fn with(bytes: &[u8]) -> io::Result<Self> {
        let mut file = Self::new()?;
        file.write_all(bytes)?;
        file.close()?;
        Ok(file)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adds to the end of the file
    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        match &mut self.file {
            Some(file) => file.write_all(bytes),
            None => Err(io::Error::other("the file is closed")),
        }
    }

    /// Done writing
    pub fn close(&mut self) -> io::Result<()> {
        match self.file.take() {
            Some(file) => file.sync_all(),
            None => Ok(()),
        }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A batch of one part of an export
enum Part {
    Beatmaps(Vec<Beatmap>),
    Events(Vec<BeatmapEvent>),
    Users(Vec<User>),
    RoleHistory(Vec<RoleChange>),
}

/// Why reading an export stopped
enum ReadError {
    /// The file isn't an export that can be read
    Refused(ImportError),
    /// What was done with a batch failed, which says nothing about the file
    Handling(String),
}

/// Gzipped like an export, or not when someone unpacked it
fn open(path: &Path) -> io::Result<Box<dyn Read>> {
    let mut reader = BufReader::new(File::open(path)?);
    let gzipped = reader.fill_buf()?.starts_with(&[0x1f, 0x8b]);
    Ok(if gzipped {
        Box::new(BufReader::new(MultiGzDecoder::new(reader)))
    } else {
        Box::new(reader)
    })
}

fn not_an_export(error: impl fmt::Display) -> ImportError {
    tracing::info!("{NOT_AN_EXPORT}: {error}");
    ImportError::not_an_export()
}

/// Only looks for the version, skipping everything else, before anything is done with the rest, whatever order the fields are
/// in. Stops reading once it has it.
fn check_version(path: &Path) -> Result<(), ImportError> {
    const FOUND: &str = "found the version";

    struct Version<'a>(&'a mut Option<serde_json::Value>);

    impl<'de> Visitor<'de> for Version<'_> {
        type Value = ();

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("an export of the planner")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
            while let Some(name) = map.next_key::<String>()? {
                if name == "version" {
                    *self.0 = Some(map.next_value()?);
                    // Stops here, without reading the rest
                    return Err(de::Error::custom(FOUND));
                }
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }

    let input = open(path).map_err(not_an_export)?;
    let mut found = None;
    let result = serde_json::Deserializer::from_reader(input).deserialize_map(Version(&mut found));
    let version = match found {
        Some(version) => version,
        None => {
            if let Err(error) = result {
                return Err(not_an_export(error));
            }
            return Err(ImportError::not_an_export());
        }
    };

    // Jackson also reads a number written as text
    let number = version
        .as_i64()
        .or_else(|| version.as_str().and_then(|it| it.trim().parse().ok()));
    match number {
        Some(VERSION) => Ok(()),
        Some(other) => Err(ImportError(format!(
            "This export has version {other}, this planner reads version {VERSION}"
        ))),
        None => Err(ImportError::not_an_export()),
    }
}

type Handler<'a> = &'a mut dyn FnMut(Part) -> Result<(), String>;

/// Goes through an export a batch at a time, returns when it was exported
fn read_export(path: &Path, handle: Handler) -> Result<Time, ReadError> {
    let input = open(path).map_err(|error| ReadError::Refused(not_an_export(error)))?;
    let mut failed = None;
    let result = serde_json::Deserializer::from_reader(input).deserialize_map(Export {
        handle,
        failed: &mut failed,
    });
    if let Some(failure) = failed {
        return Err(ReadError::Handling(failure));
    }
    match result {
        Ok(Some(exported_at)) => Ok(exported_at),
        Ok(None) => Err(ReadError::Refused(ImportError::not_an_export())),
        Err(error) => Err(ReadError::Refused(not_an_export(error))),
    }
}

struct Export<'a> {
    handle: Handler<'a>,
    failed: &'a mut Option<String>,
}

impl Export<'_> {
    fn batches<T>(&mut self, wrap: fn(Vec<T>) -> Part) -> Batches<'_, T> {
        Batches {
            handle: &mut *self.handle,
            failed: &mut *self.failed,
            wrap,
            kind: PhantomData,
        }
    }
}

impl<'de> Visitor<'de> for Export<'_> {
    type Value = Option<Time>;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("an export of the planner")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Option<Time>, A::Error> {
        let mut exported_at = None;
        while let Some(name) = map.next_key::<String>()? {
            match name.as_str() {
                "exportedAt" => exported_at = Some(map.next_value()?),
                "beatmaps" => map.next_value_seed(self.batches(Part::Beatmaps))?,
                "events" => map.next_value_seed(self.batches(Part::Events))?,
                "users" => map.next_value_seed(self.batches(Part::Users))?,
                "roleHistory" => map.next_value_seed(self.batches(Part::RoleHistory))?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(exported_at)
    }
}

/// A list of an export, handed on a batch at a time
struct Batches<'a, T> {
    handle: Handler<'a>,
    failed: &'a mut Option<String>,
    wrap: fn(Vec<T>) -> Part,
    kind: PhantomData<T>,
}

impl<T> Batches<'_, T> {
    fn hand_on<E: de::Error>(&mut self, batch: Vec<T>) -> Result<(), E> {
        (self.handle)((self.wrap)(batch)).map_err(|failure| {
            *self.failed = Some(failure);
            E::custom("stopped")
        })
    }
}

impl<'de, T: Deserialize<'de>> DeserializeSeed<'de> for Batches<'_, T> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de, T: Deserialize<'de>> Visitor<'de> for Batches<'_, T> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a list")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        let mut batch = Vec::with_capacity(BATCH_SIZE);
        while let Some(value) = seq.next_element::<T>()? {
            batch.push(value);
            if batch.len() == BATCH_SIZE {
                let full = std::mem::replace(&mut batch, Vec::with_capacity(BATCH_SIZE));
                self.hand_on(full)?;
            }
        }
        if !batch.is_empty() {
            self.hand_on(batch)?;
        }
        Ok(())
    }
}

/// Reads an export on a thread of its own, handing on the batches `wanted` accepts. At most one batch waits to be handled,
/// so only a few batches are in memory at once. Dropping the receiver stops the reading.
fn stream(
    path: PathBuf,
    wanted: fn(&Part) -> bool,
) -> (mpsc::Receiver<Part>, JoinHandle<Result<Time, ReadError>>) {
    let (sender, receiver) = mpsc::channel(1);
    let reading = tokio::task::spawn_blocking(move || {
        read_export(&path, &mut |part| {
            if !wanted(&part) {
                return Ok(());
            }
            sender
                .blocking_send(part)
                .map_err(|_| "the import stopped".to_owned())
        })
    });
    (receiver, reading)
}

pub struct TransferService {
    beatmaps: Arc<BeatmapStore>,
    events: Arc<BeatmapEventStore>,
    users: Arc<UserStore>,
    user_service: Arc<UserService>,
    role_history: Arc<RoleHistoryService>,
    clock: Arc<dyn Clock>,
    status: Mutex<ImportStatus>,
    /// Held while an import starts, so two can't start at once
    starting: tokio::sync::Mutex<()>,
    running: Mutex<Option<JoinHandle<()>>>,
    /// Imports wait while it is held, see [`TransferService::hold`]
    gate: Arc<RwLock<()>>,
}

impl TransferService {
    pub fn new(
        beatmaps: Arc<BeatmapStore>,
        events: Arc<BeatmapEventStore>,
        users: Arc<UserStore>,
        user_service: Arc<UserService>,
        role_history: Arc<RoleHistoryService>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        TransferService {
            beatmaps,
            events,
            users,
            user_service,
            role_history,
            clock,
            status: Mutex::new(ImportStatus::default()),
            starting: tokio::sync::Mutex::new(()),
            running: Mutex::new(None),
            gate: Arc::new(RwLock::new(())),
        }
    }

    /// Every ranked beatmap, its history, the users it mentions and the role history, gzipped
    pub async fn export(&self) -> Result<Vec<u8>> {
        let ranked = self
            .beatmaps
            .find_all(|beatmap| beatmap.status == BeatmapStatus::Ranked);

        // The nominators, then the mapper, of each beatmap, each once in the order first seen
        let mut seen = HashSet::new();
        let mut users = Vec::new();
        for beatmap in &ranked {
            let nominators = beatmap
                .gamemodes
                .iter()
                .flat_map(|mode| mode.nominators.iter().map(|it| &it.nominator_id));
            for user_id in nominators.chain([&beatmap.mapper_id]) {
                if seen.insert(user_id.clone())
                    && let Some(user) = self.users.find_user(user_id)
                {
                    users.push(user);
                }
            }
        }

        let ids: Vec<Id> = ranked.iter().map(|it| it.osu_id.clone()).collect();
        let export = PlannerExport {
            version: VERSION,
            exported_at: Time::from_millis(self.clock.now_millis()),
            events: self.events.find_all_of(&ids).await?,
            beatmaps: ranked,
            users,
            role_history: self.role_history.find_all().await?,
        };
        tracing::info!(
            "Exported {} ranked beatmaps, {} users and {} role changes",
            export.beatmaps.len(),
            export.users.len(),
            export.role_history.len()
        );

        tokio::task::spawn_blocking(move || {
            let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
            serde_json::to_writer(&mut gzip, &export)
                .map_err(io::Error::from)
                .and_then(|()| gzip.finish())
        })
        .await
        .map_err(|error| ServiceError::Store(StoreError::Document(error.to_string())))?
        .map_err(|error| ServiceError::Store(StoreError::Document(error.to_string())))
    }

    /// What importing the file would do. Fails when it isn't an export of the planner.
    pub async fn check(&self, file: &Path) -> Result<ImportSummary, ImportError> {
        let beatmaps = self.beatmaps.clone();
        let users = self.users.clone();
        let file = file.to_owned();
        tokio::task::spawn_blocking(move || summarize(&file, &beatmaps, &users))
            .await
            .unwrap_or_else(|error| Err(ImportError(format!("The import stopped: {error}"))))
    }

    /// [`TransferService::check`] of these bytes
    pub async fn check_bytes(&self, bytes: &[u8]) -> Result<ImportSummary, ImportError> {
        let file = TempFile::with(bytes).map_err(not_an_export)?;
        self.check(file.path()).await
    }

    /// Starts adding what is new in the background, [`TransferService::find_status`] tells how it goes. The file is deleted
    /// afterwards. Fails when it isn't an export of the planner, or another import is still going.
    pub async fn start(self: &Arc<Self>, file: TempFile) -> Result<ImportSummary, ImportError> {
        let _starting = self.starting.lock().await;
        if self.status.lock().running {
            return Err(ImportError("Another import is still going".to_owned()));
        }

        let summary = self.check(file.path()).await?;
        *self.status.lock() = ImportStatus {
            running: true,
            last: Some(summary.clone()),
            failed: None,
        };

        let service = self.clone();
        let started = summary.clone();
        let running = tokio::spawn(async move {
            let _open = service.gate.read().await;
            let status = match service.run(file.path(), &started).await {
                Ok(last) => ImportStatus {
                    running: false,
                    last: Some(last),
                    failed: None,
                },
                Err(failure) => {
                    tracing::error!("The import stopped: {failure}");
                    ImportStatus {
                        running: false,
                        last: Some(started),
                        failed: Some(format!("The import stopped: {failure}")),
                    }
                }
            };
            *service.status.lock() = status;
            drop(file);
        });
        *self.running.lock() = Some(running);
        Ok(summary)
    }

    /// [`TransferService::start`] with these bytes
    pub async fn start_bytes(self: &Arc<Self>, bytes: &[u8]) -> Result<ImportSummary, ImportError> {
        let file = TempFile::with(bytes).map_err(not_an_export)?;
        self.start(file).await
    }

    pub fn find_status(&self) -> ImportStatus {
        self.status.lock().clone()
    }

    /// Waits until the import is done, for tests
    pub async fn finish(&self) {
        let running = self.running.lock().take();
        if let Some(running) = running {
            let _ = running.await;
        }
    }

    /// Imports wait until the guard is dropped, so a test sees one while it runs
    pub async fn hold(&self) -> OwnedRwLockWriteGuard<()> {
        self.gate.clone().write_owned().await
    }

    async fn run(&self, file: &Path, summary: &ImportSummary) -> Result<ImportSummary, String> {
        // The names first, so the beatmaps show them straight away
        let mut added_users = 0;
        let mut role_changes = 0;
        let (mut parts, reading) = stream(file.to_owned(), |part| {
            matches!(part, Part::Users(_) | Part::RoleHistory(_))
        });
        while let Some(part) = parts.recv().await {
            match part {
                // Nobody on the planner waits for them, they only nominated or mapped beatmaps that are ranked
                Part::Users(batch) => {
                    added_users += self
                        .users
                        .save_all_missing(batch, false)
                        .await
                        .map_err(|it| it.to_string())?
                        .len();
                }
                Part::RoleHistory(batch) => {
                    role_changes += self
                        .role_history
                        .save_all(&batch)
                        .await
                        .map_err(|it| it.to_string())?;
                }
                Part::Beatmaps(_) | Part::Events(_) => {}
            }
        }
        finished(reading).await?;

        let mut added: HashSet<Id> = HashSet::new();
        let (mut parts, reading) = stream(file.to_owned(), |part| {
            matches!(part, Part::Beatmaps(_) | Part::Events(_))
        });
        while let Some(part) = parts.recv().await {
            match part {
                Part::Beatmaps(batch) => {
                    let ranked = batch
                        .into_iter()
                        .filter(|it| it.status == BeatmapStatus::Ranked)
                        .collect();
                    let inserted = self
                        .beatmaps
                        .insert_all_missing(ranked)
                        .await
                        .map_err(|it| it.to_string())?;
                    added.extend(inserted.iter().map(|it| it.osu_id.clone()));
                }
                Part::Events(batch) => {
                    let of_new: Vec<BeatmapEvent> = batch
                        .into_iter()
                        .filter(|it| added.contains(&it.beatmap_id))
                        .collect();
                    self.events
                        .insert_all(&of_new)
                        .await
                        .map_err(|it| it.to_string())?;
                }
                Part::Users(_) | Part::RoleHistory(_) => {}
            }
        }
        finished(reading).await?;

        // Also the users this planner knew already may have nominated some of the new beatmaps
        let ranked = self
            .beatmaps
            .find_all(|beatmap| beatmap.status == BeatmapStatus::Ranked);
        self.user_service
            .mark_former_nominators(ranked.iter().map(|it| &**it))
            .await
            .map_err(|it| it.to_string())?;
        tracing::info!(
            "Imported {} ranked beatmaps, {added_users} users and {role_changes} role changes of the export of {}",
            added.len(),
            summary.exported_at
        );
        Ok(ImportSummary {
            new_beatmaps: added.len(),
            new_users: added_users,
            role_changes,
            ..summary.clone()
        })
    }
}

async fn finished(reading: JoinHandle<Result<Time, ReadError>>) -> Result<(), String> {
    match reading.await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(ReadError::Refused(error))) => Err(error.0),
        Ok(Err(ReadError::Handling(failure))) => Err(failure),
        Err(error) => Err(error.to_string()),
    }
}

/// What importing the file would do, reading it twice: once for the version, once for the rest
fn summarize(
    file: &Path,
    beatmaps: &BeatmapStore,
    users: &UserStore,
) -> Result<ImportSummary, ImportError> {
    check_version(file)?;

    let mut seen = HashSet::new();
    let mut known = 0;
    let mut not_ranked = 0;
    let mut new_ids = HashSet::new();
    let mut seen_users = HashSet::new();
    let mut known_users = 0;
    let mut new_users = 0;
    let mut events = 0;
    let mut role_changes = HashSet::new();

    let exported_at = read_export(file, &mut |part| {
        match part {
            Part::Beatmaps(batch) => {
                for beatmap in batch {
                    if !seen.insert(beatmap.osu_id.clone()) {
                        continue;
                    }
                    if beatmap.status != BeatmapStatus::Ranked {
                        not_ranked += 1;
                    } else if beatmaps.find_by_id(&beatmap.osu_id).is_some() {
                        known += 1;
                    } else {
                        new_ids.insert(beatmap.osu_id);
                    }
                }
            }
            Part::Events(batch) => {
                events += batch
                    .iter()
                    .filter(|it| new_ids.contains(&it.beatmap_id))
                    .count();
            }
            Part::Users(batch) => {
                for user in batch {
                    if !seen_users.insert(user.osu_id.clone()) {
                        continue;
                    }
                    if users.find_user(&user.osu_id).is_some() {
                        known_users += 1;
                    } else {
                        new_users += 1;
                    }
                }
            }
            Part::RoleHistory(batch) => role_changes.extend(batch.iter().map(RoleChange::key)),
        }
        Ok(())
    })
    .map_err(|error| match error {
        ReadError::Refused(error) => error,
        ReadError::Handling(failure) => ImportError(failure),
    })?;

    Ok(ImportSummary {
        new_beatmaps: new_ids.len(),
        known_beatmaps: known,
        not_ranked,
        new_users,
        known_users,
        events,
        role_changes: role_changes.len(),
        exported_at,
    })
}
