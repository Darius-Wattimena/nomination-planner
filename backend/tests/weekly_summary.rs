//! The weekly summary task: `WeeklySummaryContextTest` of the Kotlin backend, and its schedule, Spring's cron in UTC

mod common;
mod fake_osu;
mod planner;

use std::sync::Arc;

use bnplanner::config;
use bnplanner::service::weekly_summary::WeeklySummaryService;
use bnplanner::tasks::cron::Schedule;
use bnplanner::tasks::weekly_summary::{self, WeeklySummary};
use jiff::Timestamp;
use planner::Planner;

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn next(cron: &str, after: &str) -> String {
    Schedule::parse(cron)
        .unwrap()
        .next_after(at(after))
        .to_string()
}

// WeeklySummaryContextTest: off by default, and starts once turned on

#[tokio::test]
async fn should_post_the_weekly_summary_once_turned_on() {
    let planner = Planner::new().await;
    let service = Arc::new(WeeklySummaryService::from_services(&planner.services));
    let off = config::WeeklySummary::default();
    assert!(!off.enabled);
    assert!(
        weekly_summary::start(&off, service.clone(), planner.clock.clone())
            .unwrap()
            .is_none()
    );

    let task = WeeklySummary::new(
        service.clone(),
        Schedule::parse(&off.cron).unwrap(),
        planner.clock.clone(),
    );
    task.post().await;
    assert_eq!(4, planner.discord.sent().len());

    let on = config::WeeklySummary {
        enabled: true,
        ..off
    };
    let started = weekly_summary::start(&on, service, planner.clock.clone())
        .unwrap()
        .expect("started");
    started.abort();
}

#[tokio::test]
async fn should_wait_until_monday_nine_and_post() {
    let planner = Planner::new().await;
    planner.clock.set(at("2026-11-28T10:00:00Z"));
    let task = WeeklySummary::new(
        Arc::new(WeeklySummaryService::from_services(&planner.services)),
        Schedule::parse("0 0 9 * * MON").unwrap(),
        planner.clock.clone(),
    );

    task.wait_and_post().await;

    // Saturday 10:00 to Monday 09:00
    assert_eq!(vec![(47 * 60 * 60 * 1000) as u64], planner.clock.sleeps());
    assert_eq!(4, planner.discord.sent().len());
    // Right at that time the next one is a week later
    assert_eq!(7 * 24 * 60 * 60, task.until_next().as_secs());
}

#[tokio::test]
async fn should_refuse_a_cron_that_is_not_valid() {
    let planner = Planner::new().await;
    let service = Arc::new(WeeklySummaryService::from_services(&planner.services));
    let settings = config::WeeklySummary {
        enabled: true,
        cron: "0 9 * * MON".into(),
    };

    let error = weekly_summary::start(&settings, service, planner.clock.clone()).unwrap_err();

    assert_eq!(
        "Invalid cron expression '0 9 * * MON': has 5 fields instead of 6",
        error.to_string()
    );
}

// The schedule

#[test]
fn finds_the_next_time_of_the_default() {
    assert_eq!(
        "2026-11-30T09:00:00Z",
        next("0 0 9 * * MON", "2026-11-28T10:00:00Z")
    );
    assert_eq!(
        "2026-11-30T09:00:00Z",
        next("0 0 9 * * MON", "2026-11-30T08:59:59.999Z")
    );
    assert_eq!(
        "2026-12-07T09:00:00Z",
        next("0 0 9 * * MON", "2026-11-30T09:00:00Z")
    );
    assert_eq!(
        "2026-12-07T09:00:00Z",
        next("0 0 9 * * MON", "2026-11-30T09:00:00.500Z")
    );
}

#[test]
fn numbers_the_days_of_the_week_like_spring() {
    // 1 is Monday, Sunday is 0 and 7
    assert_eq!(
        "2026-11-30T09:00:00Z",
        next("0 0 9 * * 1", "2026-11-28T10:00:00Z")
    );
    assert_eq!(
        "2026-11-29T00:00:00Z",
        next("0 0 0 * * 0", "2026-11-28T10:00:00Z")
    );
    assert_eq!(
        "2026-11-29T00:00:00Z",
        next("0 0 0 * * 7", "2026-11-28T10:00:00Z")
    );
    assert_eq!(
        "2026-12-02T00:00:00Z",
        next("0 0 0 ? * WED-FRI", "2026-11-28T10:00:00Z")
    );
}

#[test]
fn understands_steps_lists_ranges_names_and_macros() {
    assert_eq!(
        "2026-11-28T10:15:00Z",
        next("0 */15 * * * *", "2026-11-28T10:00:00Z")
    );
    assert_eq!(
        "2026-11-28T10:00:30Z",
        next("10-50/20 * * * * *", "2026-11-28T10:00:10Z")
    );
    assert_eq!(
        "2026-12-15T06:00:00Z",
        next("0 0 6 1,15 * *", "2026-12-01T07:00:00Z")
    );
    assert_eq!(
        "2027-02-01T00:00:00Z",
        next("0 0 0 1 FEB *", "2026-11-28T10:00:00Z")
    );
    assert_eq!(
        "2026-11-29T00:00:00Z",
        next("@weekly", "2026-11-28T10:00:00Z")
    );
    assert_eq!(
        "2026-11-28T11:00:00Z",
        next("@hourly", "2026-11-28T10:00:00Z")
    );
    // Every field has to match, like Spring: the next Friday the 13th
    assert_eq!(
        "2027-08-13T00:00:00Z",
        next("0 0 0 13 * FRI", "2026-11-28T10:00:00Z")
    );
    // February 29th
    assert_eq!(
        "2028-02-29T00:00:00Z",
        next("0 0 0 29 2 *", "2026-11-28T10:00:00Z")
    );
}

#[test]
fn refuses_what_it_does_not_understand() {
    for cron in [
        "",
        "0 0 9 * *",
        "0 0 9 * * MON *",
        "60 0 9 * * *",
        "0 0 24 * * *",
        "0 0 9 0 * *",
        "0 0 9 * 13 *",
        "0 0 9 * * 8",
        "0 0 9 L * *",
        "0 0 9 * * MON#1",
        "0 0 9 * * FRI-MON",
        "*/0 * * * * *",
        "0 0 9 * * MONDAY",
    ] {
        assert!(Schedule::parse(cron).is_err(), "{cron}");
    }
}
