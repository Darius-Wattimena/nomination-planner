use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};

use super::clock::{Clock, SystemClock};

/// Waits longer after each failure, up to an hour, so osu! isn't asked again and again while something is wrong
pub struct Backoff {
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
}

struct State {
    failures: u32,
    until: Timestamp,
}

impl Backoff {
    pub const MAX_SECONDS: u64 = 3600;

    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            state: Mutex::new(State {
                failures: 0,
                until: Timestamp::UNIX_EPOCH,
            }),
        }
    }

    /// Whether it is too early to try again
    pub fn is_waiting(&self) -> bool {
        let until = self.state.lock().expect("the backoff isn't poisoned").until;
        self.clock.now() < until
    }

    /// Returns how many seconds to wait: one minute, then twice as long each time
    pub fn failed(&self) -> u64 {
        let mut state = self.state.lock().expect("the backoff isn't poisoned");
        state.failures = state.failures.saturating_add(1);
        let seconds = Self::MAX_SECONDS.min(60 << (state.failures - 1).min(6));
        state.until = self.clock.now() + SignedDuration::from_secs(seconds as i64);
        seconds
    }

    pub fn succeeded(&self) {
        let mut state = self.state.lock().expect("the backoff isn't poisoned");
        state.failures = 0;
        state.until = Timestamp::UNIX_EPOCH;
    }
}

impl Default for Backoff {
    /// On the real clock
    fn default() -> Self {
        Self::new(Arc::new(SystemClock))
    }
}
