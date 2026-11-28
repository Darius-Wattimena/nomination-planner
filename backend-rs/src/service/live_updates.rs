//! `/v2/planner/wait`, the Kotlin `LiveUpdates`: answers as soon as something changed, or after a while when nothing did. So
//! the website shows changes right away, without asking over and over. Works through every proxy, unlike a connection that
//! stays open.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::Mutex;
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use super::planner::PlannerService;
use crate::model::PlannerUpdate;
use crate::store::{BeatmapStore, UserStore};

/// Several changes at once, like a sync, are sent together: those waiting are woken this long after the first change
const COALESCE: Duration = Duration::from_millis(50);

#[derive(Clone)]
pub struct LiveUpdates {
    inner: Arc<Inner>,
}

struct Inner {
    planner: Arc<PlannerService>,
    wait: Duration,
    runtime: Handle,
    waiting: Mutex<HashMap<u64, Waiter>>,
    next_id: AtomicU64,
    wake_scheduled: AtomicBool,
    stopped: AtomicBool,
}

struct Waiter {
    since: String,
    answer: oneshot::Sender<Arc<PlannerUpdate>>,
}

/// Forgets a waiter when its request ends, also when the browser goes away
struct Forget<'a> {
    inner: &'a Inner,
    id: u64,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.inner.waiting.lock().remove(&self.id);
    }
}

impl LiveUpdates {
    /// Listens to the changes of the beatmaps and users. Has to be made inside the tokio runtime, which wakes those waiting.
    pub fn new(
        planner: Arc<PlannerService>,
        beatmaps: &BeatmapStore,
        users: &UserStore,
        wait: Duration,
    ) -> Self {
        let inner = Arc::new(Inner {
            planner,
            wait,
            runtime: Handle::current(),
            waiting: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
            wake_scheduled: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        for changes in [beatmaps.changes(), users.changes()] {
            let weak: Weak<Inner> = Arc::downgrade(&inner);
            changes.listen(move || {
                if let Some(inner) = weak.upgrade() {
                    Inner::changed(&inner);
                }
            });
        }
        Self { inner }
    }

    /// Right away when there is something to tell, or no token to tell it against; otherwise once something changed, or
    /// with nothing after `planner.wait-millis`
    pub async fn wait(&self, since: Option<&str>) -> Arc<PlannerUpdate> {
        let inner = &*self.inner;
        let update = inner.planner.find(since);
        let Some(since) = since else {
            return Arc::new(update);
        };
        if update.is_complete || has_content(&update) {
            return Arc::new(update);
        }

        let (answer, answered) = oneshot::channel();
        let id = inner.next_id.fetch_add(1, Ordering::Relaxed);
        inner.waiting.lock().insert(
            id,
            Waiter {
                since: since.to_string(),
                answer,
            },
        );
        let _forget = Forget { inner, id };
        // Something could have changed right before it was waiting
        Inner::changed(&self.inner);

        match tokio::time::timeout(inner.wait, answered).await {
            Ok(Ok(update)) => update,
            _ => Arc::new(inner.planner.find(Some(since))),
        }
    }

    /// Stops waking those waiting, who get an answer once they time out
    pub fn stop(&self) {
        self.inner.stopped.store(true, Ordering::Relaxed);
    }

    /// How many are waiting, for the tests
    pub fn waiting(&self) -> usize {
        self.inner.waiting.lock().len()
    }
}

impl Inner {
    fn changed(this: &Arc<Inner>) {
        if this.stopped.load(Ordering::Relaxed) {
            return;
        }
        if this
            .wake_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            let inner = this.clone();
            this.runtime.spawn(async move {
                tokio::time::sleep(COALESCE).await;
                inner.wake();
            });
        }
    }

    fn wake(&self) {
        self.wake_scheduled.store(false, Ordering::Release);
        if self.stopped.load(Ordering::Relaxed) {
            return;
        }
        let waiting: Vec<(u64, String)> = self
            .waiting
            .lock()
            .iter()
            .map(|(id, waiter)| (*id, waiter.since.clone()))
            .collect();
        // Many wait since the same change, which is put together once
        let mut updates: HashMap<String, Arc<PlannerUpdate>> = HashMap::new();
        for (id, since) in waiting {
            let update = updates
                .entry(since)
                .or_insert_with_key(|since| Arc::new(self.planner.find(Some(since))))
                .clone();
            if has_content(&update)
                && let Some(waiter) = self.waiting.lock().remove(&id)
            {
                let _ = waiter.answer.send(update);
            }
        }
    }
}

fn has_content(update: &PlannerUpdate) -> bool {
    !update.beatmaps.is_empty() || !update.users.is_empty() || !update.removed.is_empty()
}
