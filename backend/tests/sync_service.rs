//! `SyncServiceTest` of the Kotlin backend

mod common;
mod fake_osu;
mod planner;

use bnplanner::model::{
    Beatmap, BeatmapEventType, BeatmapStatus, Gamemode, Role, User, UserGamemode,
};
use bnplanner::osu::OsuError;
use bnplanner::service::ServiceError;
use common::planner::{beatmap, mode, mode_nominated};
use jiff::ToSpan;
use planner::{OsuBeatmap, Planner, id, ids, nomination, nominations, nominator};

async fn planner() -> Planner {
    let planner = Planner::new().await;
    planner.token();
    planner
}

async fn sync_users(planner: &Planner, users: &[&str], force: bool) -> usize {
    let queued = planner.services.sync_service.sync_users(&ids(users), force);
    planner.services.jobs.finish().await;
    queued
}

#[tokio::test]
async fn should_sync_the_pending_beatmaps_with_the_requested_statuses() {
    let planner = planner().await;
    for (index, status) in BeatmapStatus::ALL.iter().enumerate() {
        let id = index as u32 + 1;
        planner
            .save(Beatmap {
                status: *status,
                ..beatmap(&id.to_string())
            })
            .await;
        OsuBeatmap {
            title: "Synced".into(),
            ..OsuBeatmap::new(id)
        }
        .respond(&planner.osu);
    }
    let service = &planner.services.sync_service;

    assert_eq!(
        2,
        service.sync_pending_beatmaps(&[BeatmapStatus::Qualified, BeatmapStatus::Reset])
    );
    planner.services.jobs.finish().await;

    let synced: Vec<String> = planner
        .beatmaps()
        .iter()
        .filter(|it| &*it.title == "Synced")
        .map(|it| it.osu_id.to_string())
        .collect();
    assert_eq!(vec!["1", "4"], synced);
    assert_eq!(6, service.sync_pending_beatmaps(&[]));
    planner.services.jobs.finish().await;
    assert_eq!(0, service.find_waiting());
}

#[tokio::test]
async fn should_only_sync_unknown_and_restricted_users_when_not_forced() {
    let planner = planner().await;
    planner.user("10", "User 10", &[]).await;
    let save = |id: &str, name: &str, restricted| User {
        restricted: Some(restricted),
        ..User::new(id, name, Vec::new())
    };
    planner
        .services
        .users
        .save_user(save("12", "RESTRICTED", true))
        .await
        .unwrap();
    planner
        .services
        .users
        .save_user(save("13", "Fine", false))
        .await
        .unwrap();
    for id in [10, 12, 13, 14] {
        planner.osu.user(id, &format!("Synced {id}"), "[]");
    }

    assert_eq!(
        2,
        sync_users(&planner, &["10", "12", "13", "14"], false).await
    );
    let mut calls = planner.get_calls();
    calls.sort();
    assert_eq!(
        vec!["GET /api/v2/users/12?key=id", "GET /api/v2/users/14?key=id"],
        calls
    );
    assert_eq!("Synced 12", &*planner.find_user("12").unwrap().username);
    // Using the planner's own token of osu!
    assert!(
        planner
            .osu
            .requests()
            .iter()
            .filter(|it| it.method == "GET")
            .all(|it| it.header("Authorization").as_deref() == Some("Bearer own"))
    );
    // Only logged, not sent to Discord
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_sync_every_user_when_forced() {
    let planner = planner().await;
    planner.user("10", "User 10", &[]).await;
    for id in [10, 14] {
        planner.osu.user(id, &format!("Synced {id}"), "[]");
    }

    assert_eq!(2, sync_users(&planner, &["10", "14"], true).await);
    let names: Vec<String> = planner
        .users()
        .iter()
        .map(|it| it.username.to_string())
        .collect();
    assert_eq!(vec!["Synced 10", "Synced 14"], names);
    assert_eq!(0, planner.services.sync_service.find_waiting());
}

#[tokio::test]
async fn should_keep_a_user_when_osu_is_unavailable_during_a_forced_sync() {
    let planner = planner().await;
    let user = planner.user("10", "BN", &[nominator(Gamemode::Osu)]).await;
    planner
        .osu
        .respond("GET /api/v2/users/10?key=id", 503, "{}");

    sync_users(&planner, &["10"], true).await;

    assert_eq!(vec![user], planner.users());
}

#[tokio::test]
async fn should_keep_the_name_and_that_a_restricted_user_nominated_before_during_a_forced_sync() {
    let planner = planner().await;
    planner.user("10", "BN", &[nominator(Gamemode::Osu)]).await;

    sync_users(&planner, &["10"], true).await;

    assert_eq!(
        vec![User {
            restricted: Some(true),
            ..User::new(
                "10",
                // osu! no longer tells it, the name known before stays
                "BN",
                vec![UserGamemode::new(Gamemode::Osu, Role::Former)]
            )
        }],
        planner.users()
    );
    assert!(planner.discord.sent().is_empty());
}

fn since() -> jiff::civil::Date {
    jiff::tz::Offset::UTC
        .to_datetime(jiff::Timestamp::now())
        .date()
        .checked_sub(30.days())
        .unwrap()
}

fn nomination_event(id: u64, beatmap: u32, user: u32, modes: &[&str], days_ago: i64) -> String {
    let at = jiff::Timestamp::now()
        .checked_sub((days_ago * 24).hours())
        .unwrap()
        .round(jiff::Unit::Second)
        .unwrap();
    let modes: Vec<String> = modes.iter().map(|it| format!("\"{it}\"")).collect();
    format!(
        r#"{{"id":{id},"type":"nominate","comment":{{"modes":[{}]}},"user_id":{user},"created_at":"{at}","beatmapset":{{"id":{beatmap}}}}}"#,
        modes.join(",")
    )
}

fn nominations_page(planner: &Planner, page: u32, events: &[String]) {
    planner.osu.respond(
        &format!(
            "GET /api/v2/beatmapsets/events?types%5B%5D=nominate&min_date={}&limit=50&page={page}",
            since()
        ),
        200,
        format!(r#"{{"events":[{}]}}"#, events.join(",")),
    );
}

async fn import_missing(planner: &Planner) -> bool {
    let started = planner.services.sync_service.import_missing_beatmaps(30);
    planner.services.jobs.finish().await;
    started
}

#[tokio::test]
async fn should_import_the_beatmaps_nominated_on_osu_that_are_not_on_the_planner() {
    let planner = planner().await;
    planner
        .save(Beatmap {
            title: "Planned".into(),
            ..beatmap("5")
        })
        .await;
    for id in [20, 21, 22] {
        planner.osu.user(id, &format!("BN {id}"), "[]");
    }
    planner.osu.user(10, "Mapper", "[]");
    nominations_page(
        &planner,
        1,
        &[
            nomination_event(9, 6, 21, &["taiko"], 1),
            nomination_event(8, 6, 20, &["osu"], 1),
            nomination_event(7, 5, 20, &["osu"], 1),
            nomination_event(6, 7, 22, &["osu"], 1),
        ],
    );
    // Older than asked for, where it stops
    nominations_page(
        &planner,
        2,
        &[
            nomination_event(5, 7, 21, &["osu"], 1),
            nomination_event(4, 8, 21, &["osu"], 40),
        ],
    );
    OsuBeatmap {
        nominations: nominations(&[nomination(20, &["osu"]), nomination(21, &["taiko"])]),
        ..OsuBeatmap::new(6)
    }
    .respond(&planner.osu);
    // Reset since
    OsuBeatmap::new(7).respond(&planner.osu);
    OsuBeatmap {
        ranked: -2,
        ..OsuBeatmap::new(8)
    }
    .respond(&planner.osu);

    assert!(import_missing(&planner).await);

    let nominated = planner.stored("6");
    assert_eq!(BeatmapStatus::Nominated, nominated.status);
    assert_eq!(
        vec![
            mode_nominated(Gamemode::Osu, "20", "0", true, false),
            mode_nominated(Gamemode::Taiko, "21", "0", true, false)
        ],
        nominated.gamemodes.to_vec()
    );
    let reset = planner.stored("7");
    assert_eq!(BeatmapStatus::Reset, reset.status);
    assert_eq!(
        vec![mode(Gamemode::Osu, "21", "22")],
        reset.gamemodes.to_vec()
    );
    // Already there, and older than asked for
    assert_eq!("Planned", &*planner.stored("5").title);
    assert!(planner.services.beatmaps.find_by_id(&id("8")).is_none());
    assert!(!planner.osu.calls().iter().any(|it| it.ends_with("&page=3")));
    let mut beatmap_sets: Vec<String> = planner
        .osu
        .requests()
        .iter()
        .map(|it| it.uri.clone())
        .filter(|it| {
            it.strip_prefix("/api/v2/beatmapsets/")
                .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    beatmap_sets.sort();
    beatmap_sets.dedup();
    assert_eq!(
        vec!["/api/v2/beatmapsets/6", "/api/v2/beatmapsets/7"],
        beatmap_sets
    );

    let added = planner
        .services
        .events
        .find_newest(&id("7"), 10)
        .await
        .unwrap();
    assert_eq!(1, added.len());
    assert_eq!(BeatmapEventType::Added, added[0].kind);
    assert_eq!(None, added[0].user_id);
    assert_eq!(Some(BeatmapStatus::Reset), added[0].status);
    // Only logged, not sent to Discord
    assert!(planner.discord.sent().is_empty());
    assert_eq!(0, planner.services.sync_service.find_waiting());
}

#[tokio::test]
async fn should_leave_out_a_beatmap_that_was_imported_meanwhile() {
    let planner = planner().await;
    planner.osu.user(20, "BN", "[]");
    planner.osu.user(10, "Mapper", "[]");
    nominations_page(&planner, 1, &[nomination_event(1, 6, 20, &["osu"], 1)]);
    nominations_page(&planner, 2, &[]);
    OsuBeatmap {
        ranked: 1,
        ranked_date: Some("2024-05-06T07:08:09Z".into()),
        nominations: nominations(&[nomination(20, &["osu"])]),
        ..OsuBeatmap::new(6)
    }
    .respond(&planner.osu);

    import_missing(&planner).await;
    assert_eq!(BeatmapStatus::Ranked, planner.stored("6").status);
    planner.osu.clear_requests();
    import_missing(&planner).await;

    let api: Vec<String> = planner
        .osu
        .requests()
        .iter()
        .map(|it| it.uri.clone())
        .filter(|it| it.starts_with("/api"))
        .collect();
    assert_eq!(
        [1, 2]
            .map(|page| format!(
                "/api/v2/beatmapsets/events?types%5B%5D=nominate&min_date={}&limit=50&page={page}",
                since()
            ))
            .to_vec(),
        api
    );
}

fn group(planner: &Planner, id: u32, members: &[u32]) {
    let users: Vec<String> = members
        .iter()
        .map(|it| format!(r#"{{"id":{it},"username":"U{it}"}}"#))
        .collect();
    planner.osu.respond(
        &format!("GET /groups/{id}"),
        200,
        format!(
            r#"<html><script id="json-users" type="application/json">[{}]</script></html>"#,
            users.join(",")
        ),
    );
}

#[tokio::test]
async fn should_sync_everyone_in_the_groups_on_osu_and_who_left_them() {
    let planner = planner().await;
    planner
        .user("30", "Left", &[nominator(Gamemode::Osu)])
        .await;
    planner
        .user(
            "31",
            "Mapper",
            &[UserGamemode::new(Gamemode::Osu, Role::Mapper)],
        )
        .await;
    group(&planner, 28, &[20, 21]);
    group(&planner, 32, &[22]);
    group(&planner, 7, &[21, 23]);
    for id in [20, 21, 22, 23, 30] {
        planner.osu.user(id, &format!("Synced {id}"), "[]");
    }

    assert_eq!(
        5,
        planner
            .services
            .sync_service
            .sync_group_members()
            .await
            .unwrap()
    );
    planner.services.jobs.finish().await;

    let mut users: Vec<String> = planner
        .get_calls()
        .into_iter()
        .filter(|it| it.contains("/users/"))
        .collect();
    users.sort();
    assert_eq!(
        [20, 21, 22, 23, 30]
            .map(|it| format!("GET /api/v2/users/{it}?key=id"))
            .to_vec(),
        users
    );
    assert_eq!("Synced 30", &*planner.find_user("30").unwrap().username);
}

#[tokio::test]
async fn should_not_sync_the_groups_when_osu_doesnt_tell_who_is_in_them() {
    let planner = planner().await;
    group(&planner, 28, &[20]);
    planner
        .osu
        .respond("GET /groups/32", 200, "<html>Changed</html>");

    assert!(matches!(
        planner.services.sync_service.sync_group_members().await,
        Err(ServiceError::Osu(OsuError::Unavailable { .. }))
    ));
    assert_eq!(0, planner.services.sync_service.find_waiting());
}
