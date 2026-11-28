//! `OsuJobsTest` of the Kotlin backend, with the background sync. The jobs that wait on a mock there wait on a slow fake
//! osu! here.

mod common;
mod fake_osu;
mod planner;

use std::sync::Arc;
use std::time::Duration;

use bnplanner::model::{Beatmap, BeatmapStatus};
use bnplanner::osu::{Clock, OsuService};
use bnplanner::tasks::BackgroundSync;
use common::planner::beatmap;
use planner::{OsuBeatmap, Planner, ids};

const OWN: &str = r#"{"token_type":"Bearer","expires_in":86400,"access_token":"own"}"#;

#[tokio::test]
async fn should_sync_one_after_the_other_with_the_token_of_the_planner() {
    let planner = Planner::new().await;
    planner.osu.respond("POST /oauth/token", 200, OWN);
    for id in [1, 2, 3] {
        planner.save(beatmap(&id.to_string())).await;
        OsuBeatmap {
            ranked: 3,
            ..OsuBeatmap::new(id)
        }
        .respond(&planner.osu);
    }
    let jobs = &planner.services.jobs;

    assert_eq!(4, jobs.sync_beatmaps(ids(&["1", "2", "3", "unknown"])));
    jobs.finish().await;

    assert!(
        planner
            .beatmaps()
            .iter()
            .all(|it| it.status == BeatmapStatus::Qualified)
    );
    assert_eq!(0, jobs.waiting());
    assert!(
        planner
            .osu
            .requests()
            .iter()
            .filter(|it| it.uri.starts_with("/api"))
            .all(|it| it.header("Authorization").as_deref() == Some("Bearer own"))
    );
}

#[tokio::test]
async fn should_not_sync_without_a_token_of_the_planner() {
    let planner = Planner::new().await;
    planner.osu.respond("POST /oauth/token", 401, "{}");
    planner.save(beatmap("1")).await;
    planner.user("10", "Known", &[]).await;
    let jobs = &planner.services.jobs;

    assert_eq!(1, jobs.sync_beatmaps(ids(&["1"])));
    assert_eq!(1, jobs.sync_users(ids(&["10"])));
    jobs.finish().await;

    assert_eq!(
        vec!["POST /oauth/token", "POST /oauth/token"],
        planner.osu.calls()
    );
    assert_eq!("Known", &*planner.find_user("10").unwrap().username);
    assert_eq!(0, jobs.waiting());
}

#[tokio::test]
async fn should_not_queue_what_is_already_waiting_and_continue_after_a_failure() {
    let planner = Planner::new().await;
    planner.token();
    planner.save(beatmap("1")).await;
    planner.save(beatmap("2")).await;
    // Takes a while and then fails
    planner.osu.respond_slowly(
        "GET /api/v2/beatmapsets/1",
        Duration::from_millis(300),
        "not json",
    );
    OsuBeatmap {
        ranked: 3,
        ..OsuBeatmap::new(2)
    }
    .respond(&planner.osu);
    let jobs = &planner.services.jobs;

    assert_eq!(2, jobs.sync_beatmaps(ids(&["1", "2"])));
    // Started the first
    while !planner
        .osu
        .calls()
        .iter()
        .any(|it| it.ends_with("/beatmapsets/1"))
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(0, jobs.sync_beatmaps(ids(&["1", "2", "1"])));
    assert_eq!(1, jobs.sync_users(ids(&["1"])));
    assert_eq!(0, jobs.sync_users(ids(&["1"])));
    assert_eq!(3, jobs.waiting());
    jobs.finish().await;
    assert_eq!(0, jobs.waiting());
    assert_eq!(BeatmapStatus::Qualified, planner.stored("2").status);

    // Done, so it can be queued again
    assert_eq!(1, jobs.sync_beatmaps(ids(&["1"])));
    jobs.finish().await;
    assert_eq!(
        2,
        planner
            .osu
            .calls()
            .iter()
            .filter(|it| it.ends_with("/beatmapsets/1"))
            .count()
    );
    assert_eq!(0, jobs.waiting());
}

#[tokio::test]
async fn should_stop_the_job_running_and_leave_what_is_still_queued() {
    let planner = Planner::new().await;
    planner.token();
    planner.save(beatmap("1")).await;
    planner.save(beatmap("2")).await;
    planner
        .osu
        .respond_slowly("GET /api/v2/beatmapsets/1", Duration::from_secs(60), "{}");
    let jobs = &planner.services.jobs;

    assert_eq!(2, jobs.sync_beatmaps(ids(&["1", "2"])));
    while !planner
        .osu
        .calls()
        .iter()
        .any(|it| it.ends_with("/beatmapsets/1"))
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::timeout(Duration::from_secs(5), jobs.stop())
        .await
        .expect("stops the job that is running");

    // What was still queued is left for the restart, what is queued afterwards is not kept
    assert_eq!(1, jobs.waiting());
    assert_eq!(0, jobs.sync_beatmaps(ids(&["3"])));
    assert_eq!(0, jobs.sync_users(ids(&["4", "5"])));
    assert_eq!(1, jobs.waiting());
    assert!(
        !planner
            .osu
            .calls()
            .iter()
            .any(|it| it.ends_with("/beatmapsets/2"))
    );
}

#[tokio::test]
async fn should_get_a_token_of_the_planner_itself_and_keep_it() {
    let planner = Planner::new().await;
    planner.osu.respond("POST /oauth/token", 200, OWN);
    let osu = &planner.services.osu_service;

    assert_eq!(Some("own".to_owned()), osu.find_client_token().await);
    assert_eq!(Some("own".to_owned()), osu.find_client_token().await);
    assert_eq!(1, planner.osu.calls().len());
    let body = planner.osu.requests()[0].body.clone();
    for expected in [
        r#""grant_type":"client_credentials""#,
        r#""scope":"public""#,
        r#""client_id":14229"#,
    ] {
        assert!(body.contains(expected), "{body}");
    }
}

#[tokio::test]
async fn should_get_a_new_token_when_it_expires_and_nothing_when_osu_refuses() {
    let planner = Planner::new().await;
    planner.osu.respond(
        "POST /oauth/token",
        200,
        r#"{"token_type":"Bearer","expires_in":60,"access_token":"short"}"#,
    );
    let osu = &planner.services.osu_service;

    assert_eq!(Some("short".to_owned()), osu.find_client_token().await);
    assert_eq!(Some("short".to_owned()), osu.find_client_token().await);
    assert_eq!(2, planner.osu.calls().len());

    planner.osu.respond("POST /oauth/token", 401, "{}");
    assert_eq!(None, osu.find_client_token().await);
}

fn background_sync(planner: &Planner, osu: Arc<OsuService>, per_minute: usize) -> BackgroundSync {
    BackgroundSync::new(
        planner.services.beatmaps.clone(),
        osu,
        planner.services.jobs.clone(),
        per_minute,
        planner.clock.clone(),
    )
}

#[tokio::test]
async fn should_keep_the_beatmaps_in_progress_up_to_date_the_ones_checked_longest_ago_first() {
    let planner = Planner::new().await;
    planner.osu.respond("POST /oauth/token", 200, OWN);
    for status in BeatmapStatus::ALL {
        planner
            .save(Beatmap {
                status: *status,
                ..beatmap(status.as_str())
            })
            .await;
    }
    let sync = background_sync(&planner, planner.services.osu_service.clone(), 4);

    let first = sync.sync().await;
    assert_eq!(4, first.len());
    planner.clock.advance(Duration::from_secs(60));
    let second = sync.sync().await;
    let mut both: Vec<String> = first
        .iter()
        .chain(&second)
        .map(|it| it.to_string())
        .collect();
    both.sort();
    both.dedup();
    assert_eq!(
        vec![
            "Disqualified",
            "Nominated",
            "Pending",
            "Qualified",
            "Reset",
            "Unfinished"
        ],
        both
    );
    assert_eq!(first[..2], second[2..]);
    planner.services.jobs.finish().await;
    assert!(
        planner
            .osu
            .requests()
            .iter()
            .filter(|it| it.uri.starts_with("/api"))
            .all(|it| it.header("Authorization").as_deref() == Some("Bearer own"))
    );
}

#[tokio::test]
async fn should_not_sync_in_the_background_without_a_token() {
    let planner = Planner::new().await;
    planner.osu.respond("POST /oauth/token", 401, "{}");
    planner.save(beatmap("1")).await;
    let osu = Arc::new(OsuService::new(
        planner.services.osu_client.clone(),
        planner.clock.clone() as Arc<dyn Clock>,
    ));

    assert!(background_sync(&planner, osu, 4).sync().await.is_empty());
    assert_eq!(0, planner.services.jobs.waiting());
}

#[tokio::test]
async fn should_start_nothing_while_held_for_a_test() {
    let planner = Planner::new().await;
    planner.token();
    planner.save(beatmap("1")).await;
    OsuBeatmap {
        ranked: 3,
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    let jobs = &planner.services.jobs;

    let held = jobs.hold().await;
    assert_eq!(1, jobs.sync_beatmaps(ids(&["1"])));
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Waiting, and not queued twice
    assert_eq!(1, jobs.waiting());
    assert_eq!(0, jobs.sync_beatmaps(ids(&["1"])));
    assert!(planner.osu.calls().is_empty());

    drop(held);
    jobs.finish().await;
    assert_eq!(BeatmapStatus::Qualified, planner.stored("1").status);
}
