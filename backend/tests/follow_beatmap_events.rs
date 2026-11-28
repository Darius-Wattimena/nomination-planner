//! `FollowBeatmapEventsTest` of the Kotlin backend

mod common;
mod fake_osu;
mod planner;

use std::time::Duration;

use bnplanner::model::{Beatmap, BeatmapGamemode, BeatmapStatus, Gamemode};
use bnplanner::tasks::FollowBeatmapEvents;
use common::planner::{beatmap, mode, mode_nominated, time};
use common::seed;
use fake_osu::FakeOsu;
use planner::{OsuBeatmap, Planner, id, nomination, nominations, nominator};

const NAME: &str = FollowBeatmapEvents::NAME;
const MAX_PAGES: usize = FollowBeatmapEvents::MAX_PAGES;

pub fn page(events: &[String]) -> String {
    format!(
        r#"{{"events":[{}],"reviewsConfig":{{"max_blocks":100}},"users":[]}}"#,
        events.join(",")
    )
}

pub fn event(id: u64, kind: &str, beatmap: u32, user: Option<u32>, modes: &[&str]) -> String {
    let comment = if modes.is_empty() {
        "null".to_owned()
    } else {
        let modes: Vec<String> = modes.iter().map(|it| format!("\"{it}\"")).collect();
        format!(r#"{{"modes":[{}]}}"#, modes.join(","))
    };
    let user = user.map_or_else(|| "null".to_owned(), |it| it.to_string());
    format!(
        r#"{{"id":{id},"type":"{kind}","comment":{comment},"created_at":"2026-11-26T18:51:07Z","user_id":{user},"beatmapset":{{"id":{beatmap}}}}}"#
    )
}

fn with(id: &str, gamemodes: Vec<BeatmapGamemode>) -> Beatmap {
    Beatmap {
        gamemodes: gamemodes.into(),
        ..beatmap(id)
    }
}

fn status(id: &str, status: BeatmapStatus) -> Beatmap {
    Beatmap {
        status,
        ..beatmap(id)
    }
}

async fn planner() -> Planner {
    let planner = Planner::new().await;
    planner.token();
    planner
}

fn follower(planner: &Planner, import_missing: bool) -> FollowBeatmapEvents {
    let services = &planner.services;
    FollowBeatmapEvents::new(
        services.followed.clone(),
        services.osu_service.clone(),
        services.beatmap_sync.clone(),
        services.beatmaps.clone(),
        services.jobs.clone(),
        import_missing,
        planner.clock.clone(),
    )
}

async fn last(planner: &Planner) -> Option<i64> {
    planner.services.followed.find_last_id(NAME).await.unwrap()
}

async fn save_last(planner: &Planner, id: i64) {
    planner
        .services
        .followed
        .save_last_id(NAME, id)
        .await
        .unwrap();
}

fn event_calls(planner: &Planner) -> usize {
    planner
        .osu
        .calls()
        .iter()
        .filter(|it| it.starts_with("GET /api/v2/beatmapsets/events"))
        .count()
}

fn beatmap_calls(planner: &Planner) -> Vec<String> {
    planner
        .osu
        .calls()
        .into_iter()
        .filter(|it| {
            it.strip_prefix("GET /api/v2/beatmapsets/")
                .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
        })
        .collect()
}

#[tokio::test]
async fn should_start_at_the_newest_event_the_first_time_changing_nothing() {
    let planner = planner().await;
    planner
        .save(with("2527957", vec![mode(Gamemode::Mania, "0", "0")]))
        .await;
    planner
        .osu
        .beatmapset_events(1, 200, FakeOsu::sample("beatmapset-events.json"));

    assert_eq!(0, follower(&planner, true).follow().await);

    assert_eq!(Some(8058989), last(&planner).await);
    assert_eq!(
        vec![seed::parse(
            r#"{"_id":"beatmapset-events","lastId":{"$numberLong":"8058989"}}"#
        )],
        seed::stored_documents(&planner.test.db, "followed").await
    );
    assert_eq!(
        with("2527957", vec![mode(Gamemode::Mania, "0", "0")]),
        planner.stored("2527957")
    );
    assert_eq!(
        vec![
            "POST /oauth/token".to_owned(),
            format!(
                "GET /api/v2/beatmapsets/events?{}&page=1",
                FakeOsu::EVENT_TYPES
            )
        ],
        planner.osu.calls()
    );
    assert_eq!(
        Some("Bearer own".to_owned()),
        planner
            .osu
            .requests()
            .last()
            .unwrap()
            .header("Authorization")
    );
}

#[tokio::test]
async fn should_not_start_without_any_events() {
    let planner = planner().await;
    planner.osu.beatmapset_events(1, 200, r#"{"events":[]}"#);

    assert_eq!(0, follower(&planner, true).follow().await);
    assert_eq!(None, last(&planner).await);
}

#[tokio::test]
async fn should_start_at_the_newest_event_in_any_order() {
    let planner = planner().await;
    planner.osu.beatmapset_events(
        1,
        200,
        page(&[
            event(5, "qualify", 1, None, &[]),
            event(7, "qualify", 1, None, &[]),
            event(6, "qualify", 1, None, &[]),
        ]),
    );

    follower(&planner, true).follow().await;

    assert_eq!(Some(7), last(&planner).await);
}

#[tokio::test]
async fn should_apply_the_newer_events_oldest_first_and_continue_there_after_a_restart() {
    let planner = planner().await;
    planner
        .user("34587251", "Nominator", &[nominator(Gamemode::Mania)])
        .await;
    planner
        .save(with(
            "2527957",
            vec![mode(Gamemode::Mania, "34587251", "0")],
        ))
        .await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Qualified,
            ..with(
                "2652052",
                vec![mode_nominated(Gamemode::Osu, "1", "2", true, true)],
            )
        })
        .await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Qualified,
            ..with(
                "2589812",
                vec![mode_nominated(
                    Gamemode::Osu,
                    "845733",
                    "14800030",
                    true,
                    true,
                )],
            )
        })
        .await;
    // Handled already
    planner
        .save(Beatmap {
            status: BeatmapStatus::Nominated,
            ..with(
                "1316949",
                vec![mode_nominated(Gamemode::Osu, "10449071", "0", true, false)],
            )
        })
        .await;
    save_last(&planner, 8057264).await;
    planner
        .osu
        .beatmapset_events(1, 200, FakeOsu::sample("beatmapset-events.json"));

    assert_eq!(4, follower(&planner, true).follow().await);

    assert_eq!(Some(8058989), last(&planner).await);
    assert_eq!(BeatmapStatus::Qualified, planner.stored("2527957").status);
    assert_eq!(
        vec![mode_nominated(
            Gamemode::Mania,
            "34587251",
            "0",
            true,
            false
        )],
        planner.stored("2527957").gamemodes.to_vec()
    );
    assert_eq!(BeatmapStatus::Ranked, planner.stored("2652052").status);
    assert_eq!(
        Some(time("2026-11-26T16:47:13Z")),
        planner.stored("2652052").date_ranked
    );
    assert_eq!(
        BeatmapStatus::Disqualified,
        planner.stored("2589812").status
    );
    assert_eq!(
        vec![mode(Gamemode::Osu, "845733", "14800030")],
        planner.stored("2589812").gamemodes.to_vec()
    );
    assert_eq!(BeatmapStatus::Nominated, planner.stored("1316949").status);
    let statuses: Vec<String> = planner
        .discord
        .sent()
        .iter()
        .map(|it| {
            let after = it.description.split("Status: ").nth(1).unwrap();
            after.split([' ', '\n']).next().unwrap().to_owned()
        })
        .collect();
    assert_eq!(
        vec!["Disqualified", "Ranked", "Nominated", "Qualified"],
        statuses
    );

    assert_eq!(0, follower(&planner, true).follow().await);
    assert_eq!(4, planner.discord.sent().len());
    assert_eq!(2, event_calls(&planner));
    assert!(planner.clock.sleeps().is_empty());
}

#[tokio::test]
async fn should_import_a_beatmap_nominated_without_being_on_the_planner() {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    planner.osu.user(20, "BN", "[]");
    planner.osu.user(10, "Mapper", "[]");
    OsuBeatmap {
        nominations: nominations(&[nomination(20, &["taiko"])]),
        ..OsuBeatmap::new(2)
    }
    .respond(&planner.osu);
    save_last(&planner, 100).await;
    planner.osu.beatmapset_events(
        1,
        200,
        page(&[
            event(103, "qualify", 1, None, &[]),
            event(102, "nominate", 2, Some(20), &["taiko"]),
            event(100, "qualify", 1, None, &[]),
        ]),
    );

    assert_eq!(1, follower(&planner, true).follow().await);
    planner.services.jobs.finish().await;

    assert_eq!(BeatmapStatus::Nominated, planner.stored("2").status);
    assert_eq!(
        vec![mode_nominated(Gamemode::Taiko, "20", "0", true, false)],
        planner.stored("2").gamemodes.to_vec()
    );
    assert_eq!(Some(103), last(&planner).await);
}

#[tokio::test]
async fn should_not_import_a_beatmap_that_is_not_on_the_planner_when_turned_off() {
    let planner = planner().await;
    save_last(&planner, 100).await;
    planner.osu.beatmapset_events(
        1,
        200,
        page(&[
            event(102, "nominate", 2, Some(20), &["taiko"]),
            event(100, "qualify", 1, None, &[]),
        ]),
    );

    assert_eq!(0, follower(&planner, false).follow().await);
    planner.services.jobs.finish().await;

    assert!(planner.services.beatmaps.find_by_id(&id("2")).is_none());
    assert!(
        !planner
            .osu
            .calls()
            .iter()
            .any(|it| it.contains("/beatmapsets/2"))
    );
}

#[tokio::test]
async fn should_read_older_pages_until_the_last_event_handled_once_each() {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    planner.save(beatmap("2")).await;
    save_last(&planner, 100).await;
    planner.osu.beatmapset_events(
        1,
        200,
        page(&[
            event(103, "qualify", 1, None, &[]),
            event(102, "nomination_reset", 2, None, &[]),
        ]),
    );
    // Moved to the next page by a newer event
    planner.osu.beatmapset_events(
        2,
        200,
        page(&[
            event(102, "nomination_reset", 2, None, &[]),
            event(101, "disqualify", 2, None, &[]),
            event(100, "qualify", 2, None, &[]),
        ]),
    );

    assert_eq!(3, follower(&planner, true).follow().await);

    assert_eq!(BeatmapStatus::Qualified, planner.stored("1").status);
    assert_eq!(BeatmapStatus::Reset, planner.stored("2").status);
    assert_eq!(Some(103), last(&planner).await);
    assert_eq!(vec![1_000], planner.clock.sleeps());
}

#[tokio::test]
async fn should_sync_the_beatmaps_in_progress_when_too_much_happened_in_between() {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    planner.save(status("2", BeatmapStatus::Ranked)).await;
    planner.save(status("3", BeatmapStatus::Graved)).await;
    save_last(&planner, 1).await;
    for index in 1..=MAX_PAGES {
        planner.osu.beatmapset_events(
            index as u32,
            200,
            page(&[event(1000 - index as u64, "qualify", 4, None, &[])]),
        );
    }
    OsuBeatmap::new(1).respond(&planner.osu);

    assert_eq!(0, follower(&planner, true).follow().await);
    planner.services.jobs.finish().await;

    assert_eq!(MAX_PAGES, event_calls(&planner));
    assert_eq!(vec![1_000; MAX_PAGES - 1], planner.clock.sleeps());
    assert_eq!(vec!["GET /api/v2/beatmapsets/1"], beatmap_calls(&planner));
    assert_eq!(Some(999), last(&planner).await);
}

#[tokio::test]
async fn should_still_sync_the_beatmaps_in_progress_when_an_event_after_the_gap_fails() {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    planner.save(beatmap("2")).await;
    save_last(&planner, 1).await;
    for index in 2..=MAX_PAGES {
        planner.osu.beatmapset_events(
            index as u32,
            200,
            page(&[event(1000 - index as u64, "qualify", 4, None, &[])]),
        );
    }
    planner.osu.beatmapset_events(
        1,
        200,
        page(&[event(999, "nominate", 2, Some(30), &["osu"])]),
    );
    planner
        .osu
        .respond("GET /api/v2/users/30?key=id", 500, "{}");
    OsuBeatmap::new(1).respond(&planner.osu);
    OsuBeatmap::new(2).respond(&planner.osu);

    assert_eq!(0, follower(&planner, true).follow().await);
    planner.services.jobs.finish().await;

    // Already past the events that were not read
    assert_eq!(Some(998), last(&planner).await);
    assert!(beatmap_calls(&planner).contains(&"GET /api/v2/beatmapsets/1".to_owned()));
}

#[tokio::test]
async fn should_sync_only_after_following_the_events_so_those_dont_overwrite_how_the_beatmaps_are_now()
 {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    save_last(&planner, 1).await;
    for index in 1..=MAX_PAGES {
        planner.osu.beatmapset_events(
            index as u32,
            200,
            page(&[event(1000 - index as u64, "qualify", 1, None, &[])]),
        );
    }
    // Loved by now
    OsuBeatmap {
        ranked: 4,
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);

    assert_eq!(1, follower(&planner, true).follow().await);
    planner.services.jobs.finish().await;

    assert_eq!(BeatmapStatus::Graved, planner.stored("1").status);
}

#[tokio::test]
async fn should_ask_osu_which_gamemode_is_the_main_one_after_a_hybrid_is_nominated() {
    let planner = planner().await;
    planner
        .user("20", "Nominator", &[nominator(Gamemode::Osu)])
        .await;
    let hybrid = |id: &str, main: Option<Vec<Gamemode>>| Beatmap {
        main_gamemodes: main.map(Vec::into_boxed_slice),
        ..with(
            id,
            vec![
                mode(Gamemode::Osu, "0", "0"),
                mode(Gamemode::Taiko, "0", "0"),
            ],
        )
    };
    planner.save(hybrid("1", None)).await;
    planner.save(hybrid("2", Some(vec![Gamemode::Osu]))).await;
    planner
        .save(with("3", vec![mode(Gamemode::Osu, "0", "0")]))
        .await;
    planner
        .save(hybrid("4", Some(vec![Gamemode::Osu, Gamemode::Taiko])))
        .await;
    save_last(&planner, 1).await;
    planner.osu.beatmapset_events(
        1,
        200,
        page(&[
            event(6, "qualify", 1, None, &[]),
            event(5, "nominate", 4, Some(20), &["osu"]),
            event(4, "nominate", 3, Some(20), &["osu"]),
            event(3, "nominate", 2, Some(20), &["osu"]),
            event(2, "nominate", 1, Some(20), &["osu"]),
            event(1, "nominate", 1, Some(20), &["osu"]),
        ]),
    );
    OsuBeatmap::new(1).respond(&planner.osu);
    OsuBeatmap::new(4).respond(&planner.osu);

    assert_eq!(5, follower(&planner, true).follow().await);
    planner.services.jobs.finish().await;

    assert_eq!(
        vec!["GET /api/v2/beatmapsets/1", "GET /api/v2/beatmapsets/4"],
        beatmap_calls(&planner)
    );
}

#[tokio::test]
async fn should_wait_longer_after_each_failure_and_start_over_once_it_works() {
    let planner = Planner::new().await;
    planner.osu.respond("POST /oauth/token", 401, "{}");
    let follower = follower(&planner, true);
    let wait = |seconds| planner.clock.advance(Duration::from_secs(seconds));

    assert_eq!(0, follower.follow().await);
    assert_eq!(0, follower.follow().await);
    assert_eq!(1, planner.osu.calls().len());

    wait(60);
    follower.follow().await;
    wait(119);
    follower.follow().await;
    assert_eq!(2, planner.osu.calls().len());

    planner.token();
    planner.osu.beatmapset_events(1, 500, "{}");
    wait(1);
    follower.follow().await;
    assert_eq!(1, event_calls(&planner));

    planner
        .osu
        .beatmapset_events(1, 200, page(&[event(5, "qualify", 1, None, &[])]));
    wait(240);
    follower.follow().await;
    assert_eq!(Some(5), last(&planner).await);

    // Waits a minute again
    planner.osu.beatmapset_events(1, 200, "");
    follower.follow().await;
    wait(60);
    follower.follow().await;
    assert_eq!(4, event_calls(&planner));
}

#[tokio::test]
async fn should_stop_at_an_event_that_fails_to_handle_it_again_later() {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    planner.save(beatmap("2")).await;
    save_last(&planner, 10).await;
    planner.osu.beatmapset_events(
        1,
        200,
        page(&[
            event(13, "qualify", 1, None, &[]),
            event(12, "nominate", 2, Some(30), &["osu"]),
            event(11, "nominate", 1, Some(20), &["osu"]),
            event(10, "qualify", 2, None, &[]),
        ]),
    );
    planner
        .user("20", "Nominator", &[nominator(Gamemode::Osu)])
        .await;
    planner
        .osu
        .respond("GET /api/v2/users/30?key=id", 500, "{}");
    let follower = follower(&planner, true);

    assert_eq!(0, follower.follow().await);
    assert_eq!(Some(11), last(&planner).await);
    assert_eq!(BeatmapStatus::Nominated, planner.stored("1").status);
    assert_eq!(BeatmapStatus::Pending, planner.stored("2").status);

    planner.osu.user(30, "New nominator", "[]");
    planner.clock.advance(Duration::from_secs(60));

    assert_eq!(2, follower.follow().await);
    assert_eq!(Some(13), last(&planner).await);
    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "30", "0", true, false)],
        planner.stored("2").gamemodes.to_vec()
    );
    assert_eq!(BeatmapStatus::Qualified, planner.stored("1").status);
}
