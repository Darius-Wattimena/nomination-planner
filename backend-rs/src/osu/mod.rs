//! The osu! client, its rate limit and the jobs queue.
//!
//! [`OsuClient`] makes every call to osu!, one at a time through [`RateLimit`], which keeps them apart and waits when osu!
//! answers "too many requests". [`OsuService`] keeps the planner's own token. The clock and sleeping go through [`Clock`],
//! so tests don't wait.

mod backoff;
mod client;
mod clock;
mod error;
pub mod model;
mod rate_limit;
mod service;

pub use backoff::Backoff;
pub use client::{EVENTS_PER_PAGE, OsuClient, OsuSettings, USERS_PER_CALL, form_encode};
pub use clock::{Clock, FakeClock, SystemClock};
pub use error::{Failure, OsuError};
pub use rate_limit::{OsuWait, RateLimit};
pub use service::OsuService;
