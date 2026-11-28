//! `FollowGroupsTest` and `FollowContextTest` of the Kotlin backend

mod common;
mod fake_osu;
mod planner;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bnplanner::config;
use bnplanner::model::{Gamemode, Role, User, UserGamemode};
use bnplanner::osu::model::MeGroup;
use bnplanner::osu::{Clock, OsuClient};
use bnplanner::service::Services;
use bnplanner::tasks::{self, FollowBeatmapEvents, FollowGroups};
use common::TestDb;
use fake_osu::FakeOsu;
use jiff::Timestamp;
use planner::{Planner, RecordingDiscord};

const BN: u32 = MeGroup::BN;
const PBN: u32 = MeGroup::PBN;
const NAT: u32 = MeGroup::NAT;

pub fn page(events: &[String], cursor: Option<&str>) -> String {
    let cursor = cursor.map_or_else(|| "null".to_owned(), |it| format!("\"{it}\""));
    format!(
        r#"{{"cursor":null,"cursor_string":{cursor},"events":[{}],"params":{{}}}}"#,
        events.join(",")
    )
}

pub fn event(id: u64, kind: &str, group: u32, user: u32, modes: &[&str]) -> String {
    let playmodes = if modes.is_empty() {
        "null".to_owned()
    } else {
        let modes: Vec<String> = modes.iter().map(|it| format!("\"{it}\"")).collect();
        format!("[{}]", modes.join(","))
    };
    format!(
        r#"{{"created_at":"2026-11-24T19:51:17Z","group_id":{group},"hidden":false,"id":{id},"type":"{kind}","user_id":{user},"playmodes":{playmodes},"user_name":"user {user}"}}"#
    )
}

fn follower(planner: &Planner) -> FollowGroups {
    let services = &planner.services;
    FollowGroups::new(
        services.followed.clone(),
        services.osu_client.clone(),
        services.user_service.clone(),
        services.role_history.clone(),
        planner.clock.clone(),
    )
}

async fn last(planner: &Planner, group: u32) -> Option<i64> {
    planner
        .services
        .followed
        .find_last_id(&format!("group-history-{group}"))
        .await
        .unwrap()
}

async fn save_last(planner: &Planner, group: u32, id: i64) {
    planner
        .services
        .followed
        .save_last_id(&format!("group-history-{group}"), id)
        .await
        .unwrap();
}

#[tokio::test]
async fn should_start_at_the_newest_change_of_each_group_the_first_time_changing_nothing() {
    let planner = Planner::new().await;
    planner
        .osu
        .group_history(BN, None, 200, FakeOsu::sample("group-history-28.json"));
    planner.osu.group_history(
        PBN,
        None,
        200,
        page(&[event(3721, "user_add", PBN, 8863359, &["taiko"])], None),
    );
    planner.osu.group_history(NAT, None, 200, page(&[], None));

    assert_eq!(0, follower(&planner).follow().await);

    assert_eq!(Some(3720), last(&planner, BN).await);
    assert_eq!(Some(3721), last(&planner, PBN).await);
    assert_eq!(None, last(&planner, NAT).await);
    assert!(planner.users().is_empty());
    assert_eq!(vec![1_000, 1_000], planner.clock.sleeps());
    assert_eq!(
        vec![
            "GET /groups/history?group_id=28",
            "GET /groups/history?group_id=32",
            "GET /groups/history?group_id=7"
        ],
        planner.osu.calls()
    );
    let first = &planner.osu.requests()[0];
    assert_eq!(Some("application/json".to_owned()), first.header("Accept"));
    assert_eq!(None, first.header("Authorization"));
}

#[tokio::test]
async fn should_apply_the_newer_changes_oldest_first_reading_older_pages_and_continue_there_after_a_restart()
 {
    let planner = Planner::new().await;
    for group in [BN, PBN, NAT] {
        save_last(&planner, group, 3700).await;
    }
    planner
        .osu
        .group_history(BN, None, 200, FakeOsu::sample("group-history-28.json"));
    planner.osu.group_history(
        BN,
        Some("eyJpZCI6MzU3OH0"),
        200,
        page(&[event(3700, "user_add", BN, 1, &["osu"])], Some("next")),
    );
    // The last page, without the last change handled
    planner.osu.group_history(
        PBN,
        None,
        200,
        page(&[event(3721, "user_add", PBN, 8863359, &["taiko"])], None),
    );
    planner.osu.group_history(
        NAT,
        None,
        200,
        page(&[event(3699, "user_add", NAT, 2, &[])], None),
    );

    assert_eq!(3, follower(&planner).follow().await);

    assert_eq!(
        Some(User::new(
            "37783133",
            "nai_",
            vec![UserGamemode::new(Gamemode::Mania, Role::Nominator)]
        )),
        planner.find_user("37783133")
    );
    assert_eq!(
        Some(User::new(
            "6233296",
            "tilda",
            vec![UserGamemode::new(Gamemode::Osu, Role::Nominator)]
        )),
        planner.find_user("6233296")
    );
    assert_eq!(
        Some(User::new(
            "8863359",
            "user 8863359",
            vec![UserGamemode::new(Gamemode::Taiko, Role::Probation)]
        )),
        planner.find_user("8863359")
    );
    assert_eq!(None, planner.find_user("270377"));
    assert_eq!(Some(3720), last(&planner, BN).await);
    assert_eq!(Some(3721), last(&planner, PBN).await);
    assert_eq!(Some(3700), last(&planner, NAT).await);
    assert_eq!(
        vec![
            "GET /groups/history?group_id=28",
            "GET /groups/history?group_id=28&cursor_string=eyJpZCI6MzU3OH0",
            "GET /groups/history?group_id=32",
            "GET /groups/history?group_id=7"
        ],
        planner.osu.calls()
    );
    // Kept in the role history as well, also who left without the planner knowing them: four of the BN, one of the PBN
    assert_eq!(
        5,
        planner
            .services
            .role_history
            .find_all()
            .await
            .unwrap()
            .len()
    );

    planner.osu.clear_requests();
    assert_eq!(0, follower(&planner).follow().await);
    assert_eq!(3, planner.osu.calls().len());
}

#[tokio::test]
async fn should_stop_reading_after_a_number_of_pages() {
    let planner = Planner::new().await;
    for group in [BN, PBN, NAT] {
        save_last(&planner, group, 1).await;
    }
    for index in 0..FollowGroups::MAX_PAGES {
        let cursor = (index > 0).then(|| format!("c{index}"));
        planner.osu.group_history(
            BN,
            cursor.as_deref(),
            200,
            page(
                &[event(1000 - index as u64, "user_set_default", BN, 1, &[])],
                Some(&format!("c{}", index + 1)),
            ),
        );
    }
    planner.osu.group_history(PBN, None, 200, page(&[], None));
    planner.osu.group_history(NAT, None, 200, page(&[], None));

    follower(&planner).follow().await;

    assert_eq!(
        FollowGroups::MAX_PAGES,
        planner
            .osu
            .calls()
            .iter()
            .filter(|it| it.contains("group_id=28"))
            .count()
    );
    assert_eq!(Some(1000), last(&planner, BN).await);
}

#[tokio::test]
async fn should_wait_after_a_failure_without_asking_about_the_other_groups() {
    let planner = Planner::new().await;
    planner.osu.group_history(BN, None, 500, "{}");
    let follower = follower(&planner);

    assert_eq!(0, follower.follow().await);
    assert_eq!(0, follower.follow().await);
    assert_eq!(1, planner.osu.calls().len());

    planner.osu.group_history(BN, None, 200, "");
    planner.clock.advance(Duration::from_secs(60));
    follower.follow().await;
    assert_eq!(2, planner.osu.calls().len());

    for group in [BN, PBN, NAT] {
        planner.osu.group_history(group, None, 200, page(&[], None));
    }
    planner.clock.advance(Duration::from_secs(120));
    follower.follow().await;
    assert_eq!(5, planner.osu.calls().len());
}

#[tokio::test]
async fn should_start_at_the_newest_change_in_any_order() {
    let planner = Planner::new().await;
    planner.osu.group_history(
        BN,
        None,
        200,
        page(
            &[
                event(5, "user_add", BN, 1, &[]),
                event(7, "user_add", BN, 1, &[]),
            ],
            None,
        ),
    );
    planner.osu.group_history(PBN, None, 200, page(&[], None));
    planner.osu.group_history(NAT, None, 200, page(&[], None));

    follower(&planner).follow().await;

    assert_eq!(Some(7), last(&planner, BN).await);
}

#[tokio::test]
async fn should_send_the_cursor_as_osu_gave_it() {
    let planner = Planner::new().await;
    planner
        .osu
        .group_history(BN, Some("a%2Bb%3D"), 200, page(&[], None));

    assert!(
        planner
            .services
            .osu_client
            .find_group_history(BN, Some("a+b="))
            .await
            .unwrap()
            .events
            .is_empty()
    );
}

/// Sleeps a thousandth of what it is asked to, so the tasks run every 60 ms instead of every minute
struct QuickClock;

impl Clock for QuickClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(tokio::time::sleep(duration / 1000))
    }
}

/// `FollowContextTest`: both are off by default, and start once turned on
#[tokio::test]
async fn should_follow_osu_once_turned_on() {
    let test = TestDb::new().await;
    let osu = FakeOsu::start().await;
    osu.token("own", 86400);
    osu.beatmapset_events(
        1,
        200,
        format!(
            r#"{{"events":[{}]}}"#,
            r#"{"id":5,"type":"qualify","comment":null,"created_at":"2026-11-26T18:51:07Z","user_id":null,"beatmapset":{"id":1}}"#
        ),
    );
    for group in FollowGroups::GROUPS {
        osu.group_history(
            group,
            None,
            200,
            page(&[event(7, "user_add", group, 1, &["osu"])], None),
        );
    }
    let clock: Arc<dyn Clock> = Arc::new(QuickClock);
    let services = Services::with_osu(
        &test.db,
        Arc::new(OsuClient::with_clock(osu.settings(), clock.clone())),
        Arc::new(RecordingDiscord::default()),
        clock,
    )
    .await
    .unwrap();

    let mut settings = config::Osu::default();
    assert!(!tasks::any_enabled(&settings));
    assert!(tasks::start(&settings, &services).is_empty());

    settings.follow_events.enabled = true;
    settings.follow_groups.enabled = true;
    let started = tasks::start(&settings, &services);
    assert_eq!(2, started.len());

    let followed = &services.followed;
    let done = async {
        loop {
            let events = followed
                .find_last_id(FollowBeatmapEvents::NAME)
                .await
                .unwrap();
            let nat = followed
                .find_last_id(&format!("group-history-{NAT}"))
                .await
                .unwrap();
            if events == Some(5) && nat == Some(7) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), done)
        .await
        .expect("both follow osu!");
    for task in started {
        task.abort();
    }
}
