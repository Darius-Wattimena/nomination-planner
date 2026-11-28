use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::clock::Clock;
use super::error::Failure;

/// How long a call to osu! may wait for its turn, like after osu! answered "too many requests"
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsuWait {
    /// Someone is waiting for the answer, they rather hear osu! is unavailable than wait minutes
    Request,
    /// Nobody is waiting for the answer, like the jobs, so it waits as long as osu! asks
    Background,
}

impl OsuWait {
    /// `None` for as long as it takes
    pub fn max_wait(self) -> Option<Duration> {
        match self {
            Self::Request => Some(Duration::from_secs(5)),
            Self::Background => None,
        }
    }
}

/// Keeps the calls to osu! apart, and waits as long as osu! asks when it answers "too many requests" before trying again.
/// Every call waits for it, also the ones of other tasks, as osu! counts all calls of the planner together.
/// A call someone is waiting for gives up instead, see [`OsuWait`].
pub struct RateLimit {
    min_interval_millis: i64,
    clock: Arc<dyn Clock>,
    /// The first moment the next call may go, in milliseconds since 1970
    next_allowed: Mutex<i64>,
}

impl RateLimit {
    pub const MAX_RETRIES: u32 = 3;
    pub const FIRST_WAIT_MILLIS: u64 = 10_000;
    pub const MAX_WAIT_MILLIS: u64 = 60_000;
    /// Some protection against a wrong header
    pub const MAX_ASKED_WAIT_MILLIS: u64 = 300_000;

    pub fn new(min_interval: Duration, clock: Arc<dyn Clock>) -> Self {
        Self {
            min_interval_millis: i64::try_from(min_interval.as_millis()).unwrap_or(i64::MAX),
            clock,
            next_allowed: Mutex::new(0),
        }
    }

    /// Performs `block` when it is its turn, again after a "too many requests" up to [`Self::MAX_RETRIES`] times.
    ///
    /// `max_wait` is how long this call may wait for its turn in total, before it gives up with [`Failure::GaveUp`];
    /// `None` waits as long as it takes. Any other failure of `block` is returned as it is, without trying again.
    pub async fn call<T, F, Fut>(
        &self,
        name: &str,
        max_wait: Option<Duration>,
        mut block: F,
    ) -> Result<T, Failure>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, Failure>>,
    {
        let start = self.clock.now_millis();
        let max_wait = max_wait.map(|it| i64::try_from(it.as_millis()).unwrap_or(i64::MAX));
        let mut attempt = 0;
        let mut refused: Option<Failure> = None;

        loop {
            self.wait_for_turn(name, start, max_wait, &refused).await?;

            match block().await {
                Err(failure) if failure.is_too_many_requests() => {
                    if attempt >= Self::MAX_RETRIES {
                        tracing::warn!(
                            "osu! still refuses {name} after {} retries, too many requests",
                            Self::MAX_RETRIES
                        );
                        return Err(failure);
                    }

                    let asked = match &failure {
                        Failure::Status { retry_after, .. } => retry_after.as_deref(),
                        _ => None,
                    };
                    let wait = Self::find_wait(asked, attempt);
                    tracing::warn!(
                        "osu! refuses {name}, too many requests. Trying again in {} s ({}/{})",
                        wait.as_millis() as f64 / 1000.0,
                        attempt + 1,
                        Self::MAX_RETRIES
                    );
                    self.delay_everyone(wait);
                    refused = Some(failure);
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    async fn wait_for_turn(
        &self,
        name: &str,
        start: i64,
        max_wait: Option<i64>,
        refused: &Option<Failure>,
    ) -> Result<(), Failure> {
        let wait = {
            let mut next_allowed = self
                .next_allowed
                .lock()
                .expect("the rate limit isn't poisoned");
            let now = self.clock.now_millis();
            let turn = now.max(*next_allowed);

            // Without taking the turn, so it is not wasted
            if max_wait.is_some_and(|max| turn - start > max) {
                return Err(Failure::GaveUp {
                    message: format!(
                        "{name} would have to wait {} s for osu!",
                        (turn - now) as f64 / 1000.0
                    ),
                    refused: refused.clone().map(Box::new),
                });
            }

            *next_allowed = turn.saturating_add(self.min_interval_millis);
            turn - now
        };

        if wait > 0 {
            self.clock.sleep(Duration::from_millis(wait as u64)).await;
        }
        Ok(())
    }

    fn delay_everyone(&self, wait: Duration) {
        let mut next_allowed = self
            .next_allowed
            .lock()
            .expect("the rate limit isn't poisoned");
        let until = self.clock.now_millis() + i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
        *next_allowed = (*next_allowed).max(until);
    }

    /// The seconds osu! asks for, otherwise longer every time
    pub fn find_wait(retry_after: Option<&str>, attempt: u32) -> Duration {
        let asked = retry_after
            .and_then(|it| it.trim().parse::<i64>().ok())
            .filter(|it| *it >= 0);

        let millis = match asked {
            Some(seconds) => (seconds as u64)
                .saturating_mul(1000)
                .min(Self::MAX_ASKED_WAIT_MILLIS),
            None => Self::FIRST_WAIT_MILLIS
                .checked_shl(attempt)
                .unwrap_or(u64::MAX)
                .min(Self::MAX_WAIT_MILLIS),
        };
        Duration::from_millis(millis)
    }
}
