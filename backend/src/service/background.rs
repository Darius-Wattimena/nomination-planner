//! Background work that can be waited for, for the tests: the replay of `contract/` waits for it before the next step, like
//! the Kotlin test waits for the admin syncs and imports.
//!
//! TODO(phase 4/5): the admin syncs, the import of missing beatmaps and the imports go through [`Background::spawn`], so
//! the replay can wait for them; and a way to hold them, for the steps the Kotlin test holds them during.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::Notify;

#[derive(Clone, Default)]
pub struct Background(Arc<Inner>);

#[derive(Default)]
struct Inner {
    running: AtomicUsize,
    idle: Notify,
}

/// Counts one piece of work as running until dropped, also when it panics
struct Running(Arc<Inner>);

impl Drop for Running {
    fn drop(&mut self) {
        if self.0.running.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

impl Background {
    /// Runs `work` on its own, counted until it ends
    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        self.0.running.fetch_add(1, Ordering::AcqRel);
        let running = Running(self.0.clone());
        tokio::spawn(async move {
            let _running = running;
            work.await;
        });
    }

    /// How much is running right now
    pub fn running(&self) -> usize {
        self.0.running.load(Ordering::Acquire)
    }

    /// Once nothing is running anymore
    pub async fn idle(&self) {
        loop {
            let notified = self.0.idle.notified();
            if self.running() == 0 {
                return;
            }
            notified.await;
        }
    }
}
