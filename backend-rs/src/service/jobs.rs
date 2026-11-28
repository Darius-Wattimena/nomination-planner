//! Calls to osu! that take a while, run one after the other, the Kotlin backend's `OsuJobs`. The rate limit of the osu!
//! client keeps them apart. Nobody waits for them, the website sees the results as they come in. They use the planner's own
//! token of osu!, so they don't depend on the login of whoever asked for them.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use tokio::sync::{Notify, OwnedRwLockWriteGuard, RwLock, mpsc};
use tokio::task::JoinHandle;

use super::{BeatmapSync, Nominators, Result, ServiceError, UserService};
use crate::model::Id;
use crate::osu::{OsuService, OsuWait};

/// Something that finds out what to sync or import, like a search through the events of osu!. Gets the planner's token.
pub type Search =
    Box<dyn FnOnce(String) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send>;

enum Work {
    Beatmap(Id),
    User(Id),
    Import(Id, Nominators),
    Search(String, Search),
}

#[derive(Clone, Copy)]
enum Kind {
    Beatmap,
    User,
    Import,
    Search,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Beatmap => "beatmap",
            Kind::User => "user",
            Kind::Import => "import",
            Kind::Search => "search",
        }
    }
}

#[derive(Default)]
struct Queued {
    beatmaps: HashSet<String>,
    users: HashSet<String>,
    imports: HashSet<String>,
    searches: HashSet<String>,
}

impl Queued {
    fn of(&mut self, kind: Kind) -> &mut HashSet<String> {
        match kind {
            Kind::Beatmap => &mut self.beatmaps,
            Kind::User => &mut self.users,
            Kind::Import => &mut self.imports,
            Kind::Search => &mut self.searches,
        }
    }

    fn len(&self) -> usize {
        self.beatmaps.len() + self.users.len() + self.imports.len() + self.searches.len()
    }
}

struct Shared {
    queued: Mutex<Queued>,
    /// Told after each job
    done: Notify,
    stopping: AtomicBool,
    /// Each job waits for it, so a test can hold the queue
    gate: Arc<RwLock<()>>,
}

/// Takes a job off the queue when dropped, also when the job is stopped halfway
struct Running<'a> {
    shared: &'a Shared,
    kind: Kind,
    key: String,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.shared.queued.lock().of(self.kind).remove(&self.key);
        self.shared.done.notify_waiters();
    }
}

pub struct OsuJobs {
    shared: Arc<Shared>,
    sender: Mutex<Option<mpsc::UnboundedSender<Work>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl OsuJobs {
    /// Starts the task that does the jobs, on the runtime this is called on
    pub fn start(
        beatmaps: Arc<BeatmapSync>,
        users: Arc<UserService>,
        osu: Arc<OsuService>,
    ) -> Arc<Self> {
        let shared = Arc::new(Shared {
            queued: Mutex::new(Queued::default()),
            done: Notify::new(),
            stopping: AtomicBool::new(false),
            gate: Arc::new(RwLock::new(())),
        });
        let (sender, mut receiver) = mpsc::unbounded_channel::<Work>();
        let worker_shared = shared.clone();
        let worker = tokio::spawn(async move {
            while let Some(work) = receiver.recv().await {
                let _open = worker_shared.gate.read().await;
                run(&worker_shared, &beatmaps, &users, &osu, work).await;
            }
        });

        Arc::new(OsuJobs {
            shared,
            sender: Mutex::new(Some(sender)),
            worker: Mutex::new(Some(worker)),
        })
    }

    /// How many beatmaps, users, imports and searches for them are still to be done
    pub fn waiting(&self) -> usize {
        self.shared.queued.lock().len()
    }

    /// Returns how many were added, a beatmap that is already waiting is not added again
    pub fn sync_beatmaps(&self, ids: impl IntoIterator<Item = Id>) -> usize {
        self.queue(
            Kind::Beatmap,
            ids.into_iter()
                .map(|id| (id.to_string(), Work::Beatmap(id))),
        )
    }

    /// Returns how many were added, a user that is already waiting is not added again
    pub fn sync_users(&self, ids: impl IntoIterator<Item = Id>) -> usize {
        self.queue(
            Kind::User,
            ids.into_iter().map(|id| (id.to_string(), Work::User(id))),
        )
    }

    /// `found` is who nominated which gamemode of each beatmap on osu!, oldest first. Returns how many were added, a beatmap
    /// that is already waiting is not added again.
    pub fn import_beatmaps(&self, found: Vec<(Id, Nominators)>) -> usize {
        self.queue(
            Kind::Import,
            found
                .into_iter()
                .map(|(id, nominated)| (id.to_string(), Work::Import(id, nominated))),
        )
    }

    /// Something that finds out what to sync or import. `false` when the same search is already waiting.
    pub fn search(&self, name: &str, search: Search) -> bool {
        self.queue(
            Kind::Search,
            std::iter::once((name.to_owned(), Work::Search(name.to_owned(), search))),
        ) == 1
    }

    fn queue(&self, kind: Kind, work: impl IntoIterator<Item = (String, Work)>) -> usize {
        let sender = self.sender.lock();
        let Some(sender) = sender.as_ref() else {
            tracing::debug!("Stopping, not syncing more of kind {}", kind.name());
            return 0;
        };
        let mut count = 0;
        for (key, work) in work {
            if !self.shared.queued.lock().of(kind).insert(key.clone()) {
                continue;
            }
            if sender.send(work).is_err() {
                self.shared.queued.lock().of(kind).remove(&key);
                tracing::debug!("Stopping, not syncing {} {key}", kind.name());
                continue;
            }
            count += 1;
        }
        count
    }

    /// For tests: no job starts until the guard is dropped, so a test sees what waits, like the Kotlin test holds the search of
    /// missing beatmaps. What is queued meanwhile still counts as waiting and is not queued twice.
    pub async fn hold(&self) -> OwnedRwLockWriteGuard<()> {
        self.shared.gate.clone().write_owned().await
    }

    /// Waits until everything that is queued is done, also what a search queued meanwhile
    pub async fn finish(&self) {
        loop {
            let done = self.shared.done.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            if self.waiting() == 0 {
                return;
            }
            done.await;
        }
    }

    /// Stops the job that is running. What is still queued is left for the syncs after the restart, and nothing is queued
    /// anymore.
    pub async fn stop(&self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        self.sender.lock().take();
        let worker = self.worker.lock().take();
        if let Some(worker) = worker {
            worker.abort();
            let _ = worker.await;
        }
    }
}

async fn run(
    shared: &Shared,
    beatmaps: &BeatmapSync,
    users: &UserService,
    osu: &OsuService,
    work: Work,
) {
    let (kind, key) = match &work {
        Work::Beatmap(id) => (Kind::Beatmap, id.to_string()),
        Work::User(id) => (Kind::User, id.to_string()),
        Work::Import(id, _) => (Kind::Import, id.to_string()),
        Work::Search(name, _) => (Kind::Search, name.clone()),
    };
    let _running = Running {
        shared,
        kind,
        key: key.clone(),
    };

    let result = async {
        let token = osu.find_client_token().await.ok_or(ServiceError::NoToken)?;
        match work {
            Work::Beatmap(id) => {
                if let Some(beatmap) = beatmaps.find_beatmap(&id) {
                    beatmaps
                        .sync_beatmap(&token, &beatmap, OsuWait::Background, None)
                        .await?;
                }
            }
            Work::User(id) => {
                users
                    .force_find_user_by_id(&token, &id, false, OsuWait::Background)
                    .await?;
                tracing::debug!("User {id} synced");
            }
            Work::Import(id, nominated) => {
                beatmaps.import_beatmap(&token, &id, &nominated).await?;
            }
            Work::Search(_, search) => search(token).await?,
        }
        Ok::<_, ServiceError>(())
    }
    .await;

    if let Err(error) = result {
        if shared.stopping.load(Ordering::SeqCst) {
            tracing::info!(
                "Stopped syncing {} {key}, the planner is stopping",
                kind.name()
            );
        } else {
            tracing::error!("Unable to sync {} {key}: {error}", kind.name());
        }
    }
}
