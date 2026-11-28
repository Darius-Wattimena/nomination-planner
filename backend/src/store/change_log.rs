use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use crate::model::Id;

type Listener = Arc<dyn Fn() + Send + Sync>;

/// Remembers when something last changed, since the start of the backend, the Kotlin backend's `ChangeLog`.
///
/// Each change gets the next version. Every id is in it once, with its last change, so it grows with what changed, not with how
/// often. The same is kept sorted by version, so finding what changed since a version only goes past what changed since.
pub struct ChangeLog {
    inner: Mutex<Inner>,
    listeners: RwLock<Vec<Listener>>,
}

#[derive(Default)]
struct Inner {
    latest: u64,
    versions: HashMap<Id, u64>,
    by_version: BTreeMap<u64, Id>,
    // The last change of each that the planner shows, which can be older than its last change
    planner_versions: HashMap<Id, u64>,
    planner_by_version: BTreeMap<u64, Id>,
}

impl Default for ChangeLog {
    fn default() -> Self {
        Self::new()
    }
}

impl ChangeLog {
    pub fn new() -> Self {
        ChangeLog {
            inner: Mutex::new(Inner::default()),
            listeners: RwLock::new(Vec::new()),
        }
    }

    /// The version of the last change, 0 before the first
    pub fn version(&self) -> u64 {
        self.inner.lock().latest
    }

    /// Has to be called after the change is visible, otherwise it could be read too early and missed.
    ///
    /// `for_planner` is false for a change the planner doesn't show, like of a beatmap that wasn't in progress before nor after.
    /// It doesn't wake those waiting for the planner.
    pub fn mark(&self, id: &Id, for_planner: bool) {
        {
            let mut inner = self.inner.lock();
            inner.latest += 1;
            let version = inner.latest;
            if let Some(before) = inner.versions.insert(id.clone(), version) {
                inner.by_version.remove(&before);
            }
            inner.by_version.insert(version, id.clone());
            if for_planner {
                if let Some(before) = inner.planner_versions.insert(id.clone(), version) {
                    inner.planner_by_version.remove(&before);
                }
                inner.planner_by_version.insert(version, id.clone());
            }
        }

        if for_planner {
            // Cloned, so a listener may add another without waiting for itself
            let listeners = self.listeners.read().clone();
            for listener in listeners {
                listener();
            }
        }
    }

    /// What changed after this version, oldest change first. With `for_planner`, only the changes the planner shows.
    pub fn find_since(&self, version: u64, for_planner: bool) -> Vec<Id> {
        let inner = self.inner.lock();
        let by_version = if for_planner {
            &inner.planner_by_version
        } else {
            &inner.by_version
        };
        by_version
            .range(version.saturating_add(1)..)
            .map(|(_, id)| id.clone())
            .collect()
    }

    /// Called after every change the planner shows, while the one making the change waits. So it has to be quick and must not
    /// read anything.
    pub fn listen(&self, listener: impl Fn() + Send + Sync + 'static) {
        self.listeners.write().push(Arc::new(listener));
    }
}
