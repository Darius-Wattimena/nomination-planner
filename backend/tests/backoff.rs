//! `BackoffTest` of the Kotlin backend

use std::sync::Arc;
use std::time::Duration;

use bnplanner::osu::{Backoff, FakeClock};
use jiff::Timestamp;

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        "2026-11-26T19:00:00Z".parse::<Timestamp>().unwrap(),
    ))
}

#[test]
fn should_wait_twice_as_long_after_each_failure_up_to_an_hour() {
    let clock = clock();
    let backoff = Backoff::new(clock.clone());
    assert!(!backoff.is_waiting());

    let waits: Vec<u64> = (0..8).map(|_| backoff.failed()).collect();
    assert_eq!(waits, vec![60, 120, 240, 480, 960, 1920, 3600, 3600]);

    assert!(backoff.is_waiting());
    clock.advance(Duration::from_secs(3599));
    assert!(backoff.is_waiting());
    clock.advance(Duration::from_secs(1));
    assert!(!backoff.is_waiting());
}

#[test]
fn should_start_over_after_it_worked() {
    let backoff = Backoff::new(clock());
    backoff.failed();
    backoff.failed();
    backoff.succeeded();

    assert!(!backoff.is_waiting());
    assert_eq!(backoff.failed(), 60);
}

#[test]
fn should_use_the_clock_by_default() {
    let backoff = Backoff::default();
    backoff.failed();

    assert!(backoff.is_waiting());
}
