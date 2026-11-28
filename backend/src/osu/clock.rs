use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};

/// The current time and waiting, so tests can make time pass without waiting (the Kotlin `Sleeper` and clock)
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;

    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;

    fn now_millis(&self) -> i64 {
        self.now().as_millisecond()
    }
}

/// The real time
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(tokio::time::sleep(duration))
    }
}

/// A clock for tests: sleeping returns at once and is remembered, and moves the time forward unless the clock is frozen
#[derive(Debug)]
pub struct FakeClock {
    state: Mutex<FakeState>,
    frozen: bool,
}

#[derive(Debug)]
struct FakeState {
    now: Timestamp,
    sleeps: Vec<Duration>,
}

impl FakeClock {
    /// Time passes while sleeping
    pub fn new(now: Timestamp) -> Self {
        Self::with(now, false)
    }

    /// Time doesn't pass while sleeping, as if another task is still waiting
    pub fn frozen(now: Timestamp) -> Self {
        Self::with(now, true)
    }

    fn with(now: Timestamp, frozen: bool) -> Self {
        Self {
            state: Mutex::new(FakeState {
                now,
                sleeps: Vec::new(),
            }),
            frozen,
        }
    }

    pub fn advance(&self, duration: Duration) {
        let mut state = self.state.lock().expect("the clock isn't poisoned");
        state.now += SignedDuration::try_from(duration).expect("a short duration");
    }

    pub fn set(&self, now: Timestamp) {
        self.state.lock().expect("the clock isn't poisoned").now = now;
    }

    /// Every sleep so far, in milliseconds
    pub fn sleeps(&self) -> Vec<u64> {
        let state = self.state.lock().expect("the clock isn't poisoned");
        state
            .sleeps
            .iter()
            .map(|it| u64::try_from(it.as_millis()).unwrap_or(u64::MAX))
            .collect()
    }

    pub fn clear_sleeps(&self) {
        self.state
            .lock()
            .expect("the clock isn't poisoned")
            .sleeps
            .clear();
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        self.state.lock().expect("the clock isn't poisoned").now
    }

    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        {
            let mut state = self.state.lock().expect("the clock isn't poisoned");
            state.sleeps.push(duration);
            if !self.frozen {
                state.now += SignedDuration::try_from(duration).expect("a short duration");
            }
        }
        Box::pin(std::future::ready(()))
    }
}
