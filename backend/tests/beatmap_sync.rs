//! The sync parts of `BeatmapServiceTest` and `BeatmapHistoryTest` of the Kotlin backend, the pure parts of `UtilTest`, and
//! replacing a nominator

mod common;
mod fake_osu;
mod planner;

use bnplanner::model::{
    Beatmap, BeatmapEvent, BeatmapEventType, BeatmapGamemode, BeatmapStatus, Gamemode, Id,
};
use bnplanner::osu::model::{BeatmapSet, NominationsSummary};
use bnplanner::osu::{OsuError, OsuWait};
use bnplanner::service::ServiceError;
use bnplanner::service::beatmap_sync::{
    find_main_gamemodes, has_enough_nominations, replace_nominator,
};
use common::planner::{beatmap, mode, mode_nominated, time, updated};
use planner::{OsuBeatmap, Planner, id, nomination, nominations};

const TOKEN: &str = "made-up-token";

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

async fn sync(planner: &Planner, beatmap: Beatmap) -> Beatmap {
    planner.save(beatmap.clone()).await;
    planner
        .services
        .beatmap_sync
        .sync_beatmap(TOKEN, &beatmap, OsuWait::Background, None)
        .await
        .unwrap();
    planner.stored(&beatmap.osu_id.to_string())
}

async fn users(planner: &Planner, ids: &[&str]) {
    for id in ids {
        planner.user(id, &format!("User {id}"), &[]).await;
    }
}

/// Oldest first, which is easier to read in a test
async fn history(planner: &Planner, id: &str) -> Vec<BeatmapEvent> {
    let mut events = planner
        .services
        .events
        .find_newest(&Id::from(id), 100)
        .await
        .unwrap();
    events.reverse();
    events
}

#[tokio::test]
async fn should_not_sync_a_ranked_beatmap() {
    let planner = Planner::new().await;
    OsuBeatmap {
        artist: "New".into(),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);

    assert_eq!(
        status("1", BeatmapStatus::Ranked),
        sync(&planner, status("1", BeatmapStatus::Ranked)).await
    );
    assert!(planner.osu.calls().is_empty());
}

#[tokio::test]
async fn should_not_change_a_beatmap_unknown_to_osu_when_syncing() {
    let planner = Planner::new().await;

    assert_eq!(beatmap("1"), sync(&planner, beatmap("1")).await);
    assert_eq!(
        Some(format!("Bearer {TOKEN}")),
        planner.osu.requests()[0].header("Authorization")
    );
}

#[tokio::test]
async fn should_update_the_details_when_syncing() {
    let planner = Planner::new().await;
    OsuBeatmap {
        artist: "New artist".into(),
        title: "New title".into(),
        creator: "New name".into(),
        user_id: 12,
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);

    assert_eq!(
        Beatmap {
            artist: "New artist".into(),
            title: "New title".into(),
            mapper: "New name".into(),
            note: "kept".into(),
            status: BeatmapStatus::Reset,
            date_updated: time("2024-05-06T07:08:09Z"),
            ..beatmap("1")
        },
        sync(
            &planner,
            Beatmap {
                note: "kept".into(),
                status: BeatmapStatus::Reset,
                date_ranked: Some(updated()),
                ..beatmap("1")
            }
        )
        .await
    );
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_update_the_status_when_syncing() {
    for (ranked, expected) in [
        (1, BeatmapStatus::Ranked),
        (2, BeatmapStatus::Ranked),
        (3, BeatmapStatus::Qualified),
        (4, BeatmapStatus::Graved),
        (0, BeatmapStatus::Unfinished),
        (-1, BeatmapStatus::Unfinished),
        (-2, BeatmapStatus::Unfinished),
    ] {
        let planner = Planner::new().await;
        OsuBeatmap {
            ranked,
            ..OsuBeatmap::new(1)
        }
        .respond(&planner.osu);

        assert_eq!(
            expected,
            sync(&planner, status("1", BeatmapStatus::Unfinished))
                .await
                .status,
            "ranked {ranked}"
        );
    }
}

#[tokio::test]
async fn should_grave_a_loved_beatmap_when_syncing_also_after_nominations() {
    let planner = Planner::new().await;
    OsuBeatmap {
        ranked: 4,
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);

    let loved = sync(
        &planner,
        Beatmap {
            status: BeatmapStatus::Qualified,
            ..with(
                "1",
                vec![mode_nominated(Gamemode::Osu, "5", "6", true, true)],
            )
        },
    )
    .await;
    assert_eq!(BeatmapStatus::Graved, loved.status);
    assert_eq!(None, loved.date_ranked);
}

#[tokio::test]
async fn should_sync_a_beatmap_right_away() {
    let planner = Planner::new().await;
    users(&planner, &["5"]).await;
    OsuBeatmap {
        title: "Synced".into(),
        nominations: nominations(&[nomination(5, &["osu"])]),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    planner.save(beatmap("1")).await;
    let service = &planner.services.beatmap_sync;

    let synced = service
        .sync_beatmap_now(TOKEN, &id("1"), &id("99"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!("Synced", &*synced.title);
    assert_eq!(BeatmapStatus::Nominated, synced.status);
    assert_eq!(
        vec!["5", "0"],
        synced.gamemodes[0]
            .nominators
            .iter()
            .map(|it| it.nominator_id.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        None,
        service
            .sync_beatmap_now(TOKEN, &id("2"), &id("99"))
            .await
            .unwrap()
    );
    assert_eq!(vec!["GET /api/v2/beatmapsets/1"], planner.osu.calls());
}

#[tokio::test]
async fn should_set_the_ranked_date_when_syncing() {
    let planner = Planner::new().await;
    OsuBeatmap {
        ranked: 1,
        ranked_date: Some("2024-04-04T04:04:04Z".into()),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    OsuBeatmap {
        ranked: 1,
        ..OsuBeatmap::new(2)
    }
    .respond(&planner.osu);

    assert_eq!(
        Some(time("2024-04-04T04:04:04Z")),
        sync(&planner, beatmap("1")).await.date_ranked
    );
    // Without a date of osu!, the moment it was synced
    assert_eq!(
        Some(planner.now()),
        sync(&planner, beatmap("2")).await.date_ranked
    );
}

#[tokio::test]
async fn should_determine_if_a_beatmap_is_nominated_reset_or_disqualified_when_syncing() {
    let planner = Planner::new().await;
    users(&planner, &["5"]).await;
    OsuBeatmap {
        nominations: nominations(&[nomination(5, &["osu"])]),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    for id in [2, 3, 4] {
        OsuBeatmap::new(id).respond(&planner.osu);
    }

    assert_eq!(
        BeatmapStatus::Nominated,
        sync(&planner, beatmap("1")).await.status
    );
    // Every nominator nominated it
    assert_eq!(
        BeatmapStatus::Disqualified,
        sync(
            &planner,
            with(
                "2",
                vec![mode_nominated(Gamemode::Osu, "5", "6", true, true)]
            )
        )
        .await
        .status
    );
    // Some nominators nominated it
    let reset = sync(
        &planner,
        with(
            "3",
            vec![
                mode_nominated(Gamemode::Osu, "5", "6", true, false),
                mode(Gamemode::Mania, "0", "0"),
            ],
        ),
    )
    .await;
    assert_eq!(BeatmapStatus::Reset, reset.status);
    assert_eq!(
        vec![
            mode(Gamemode::Osu, "5", "6"),
            mode(Gamemode::Mania, "0", "0")
        ],
        reset.gamemodes.to_vec()
    );
    // Only the main gamemode needs two nominations
    assert_eq!(
        BeatmapStatus::Disqualified,
        sync(
            &planner,
            with(
                "4",
                vec![
                    mode_nominated(Gamemode::Osu, "5", "6", true, true),
                    mode_nominated(Gamemode::Mania, "5", "6", false, true),
                ]
            )
        )
        .await
        .status
    );
}

#[tokio::test]
async fn should_remember_the_possible_main_gamemodes_when_syncing() {
    let planner = Planner::new().await;
    users(&planner, &["5"]).await;
    let summary = |id: u32, summary: &str| {
        OsuBeatmap {
            summary: summary.into(),
            ..OsuBeatmap::new(id)
        }
        .respond(&planner.osu)
    };
    summary(
        1,
        r#"{"current":0,"eligible_main_rulesets":["taiko","osu","new-mode"]}"#,
    );
    summary(2, r#"{"eligible_main_rulesets":["new-mode"]}"#);
    summary(3, r#"{"eligible_main_rulesets":null}"#);
    OsuBeatmap::new(4).respond(&planner.osu);
    OsuBeatmap::new(5).respond(&planner.osu);
    let main = |id: &str, main: Option<Vec<Gamemode>>| Beatmap {
        main_gamemodes: main.map(Vec::into_boxed_slice),
        ..beatmap(id)
    };

    assert_eq!(
        Some(vec![Gamemode::Taiko, Gamemode::Osu].into()),
        sync(&planner, main("1", None)).await.main_gamemodes
    );
    // Kept as it was, when osu! doesn't tell
    for id in ["2", "3", "4"] {
        assert_eq!(
            Some(vec![Gamemode::Mania].into()),
            sync(&planner, main(id, Some(vec![Gamemode::Mania])))
                .await
                .main_gamemodes
        );
    }
    assert_eq!(None, sync(&planner, main("5", None)).await.main_gamemodes);
}

async fn sync_nominations(current: BeatmapGamemode, nominated: &[String]) -> Vec<BeatmapGamemode> {
    let planner = Planner::new().await;
    users(&planner, &["5", "6", "7", "8"]).await;
    OsuBeatmap {
        nominations: nominations(nominated),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    sync(&planner, with("1", vec![current]))
        .await
        .gamemodes
        .to_vec()
}

fn current() -> BeatmapGamemode {
    mode(Gamemode::Osu, "5", "6")
}

#[tokio::test]
async fn should_update_the_first_nominator_when_syncing() {
    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "5", "6", true, false)],
        sync_nominations(current(), &[nomination(5, &["osu"])]).await
    );
}

#[tokio::test]
async fn should_update_the_second_nominator_when_syncing() {
    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "5", "6", false, true)],
        sync_nominations(current(), &[nomination(6, &["osu"])]).await
    );
}

#[tokio::test]
async fn should_replace_the_first_nominator_by_an_unknown_one_when_syncing() {
    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "7", "6", true, false)],
        sync_nominations(current(), &[nomination(7, &["osu"])]).await
    );
}

#[tokio::test]
async fn should_replace_both_nominators_when_syncing() {
    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "8", "5", true, true)],
        sync_nominations(
            current(),
            &[nomination(8, &["osu"]), nomination(5, &["osu"])]
        )
        .await
    );
}

#[tokio::test]
async fn should_only_use_the_first_two_nominations_when_syncing() {
    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "8", "5", true, true)],
        sync_nominations(
            current(),
            &[
                nomination(8, &["osu"]),
                nomination(5, &["osu"]),
                nomination(6, &["osu"])
            ]
        )
        .await
    );
}

#[tokio::test]
async fn should_add_new_gamemodes_when_syncing() {
    assert_eq!(
        vec![
            mode_nominated(Gamemode::Osu, "5", "6", true, false),
            mode_nominated(Gamemode::Fruits, "5", "7", true, true),
            mode_nominated(Gamemode::Mania, "7", "0", true, false),
        ],
        sync_nominations(
            current(),
            &[
                nomination(5, &["osu", "fruits"]),
                nomination(7, &["fruits", "mania"])
            ]
        )
        .await
    );
}

#[tokio::test]
async fn should_remove_gamemodes_without_nominations_when_syncing_a_ranked_beatmap() {
    let planner = Planner::new().await;
    users(&planner, &["5", "6"]).await;
    OsuBeatmap {
        ranked: 1,
        nominations: nominations(&[nomination(5, &["osu"]), nomination(6, &["osu"])]),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "5", "6", true, true)],
        sync(
            &planner,
            with(
                "1",
                vec![
                    current(),
                    mode_nominated(Gamemode::Mania, "8", "9", true, false)
                ]
            )
        )
        .await
        .gamemodes
        .to_vec()
    );
}

#[tokio::test]
async fn should_keep_a_gamemode_osu_has_difficulties_of_when_syncing_a_ranked_beatmap() {
    let planner = Planner::new().await;
    users(&planner, &["5", "6"]).await;
    // An old beatmap, of which osu! only knows the catch nomination
    OsuBeatmap {
        ranked: 1,
        nominations: nominations(&[nomination(5, &["fruits"])]),
        difficulties: vec!["fruits", "taiko"],
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    let taiko = mode_nominated(Gamemode::Taiko, "6", "0", true, false);

    assert_eq!(
        vec![
            mode_nominated(Gamemode::Fruits, "5", "0", true, false),
            taiko.clone()
        ],
        sync(
            &planner,
            with(
                "1",
                vec![
                    mode_nominated(Gamemode::Fruits, "5", "0", true, false),
                    taiko
                ]
            )
        )
        .await
        .gamemodes
        .to_vec()
    );
}

#[tokio::test]
async fn should_keep_the_gamemodes_when_osu_returns_no_nominations_for_a_ranked_beatmap() {
    let planner = Planner::new().await;
    OsuBeatmap {
        ranked: 1,
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);

    assert_eq!(
        vec![current()],
        sync(&planner, with("1", vec![current()]))
            .await
            .gamemodes
            .to_vec()
    );
}

#[tokio::test]
async fn should_find_unknown_nominators_when_syncing() {
    let planner = Planner::new().await;
    planner.osu.user(44, "New", "[]");
    OsuBeatmap {
        nominations: nominations(&[nomination(44, &["osu"])]),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "44", "0", true, false)],
        sync(&planner, beatmap("1")).await.gamemodes.to_vec()
    );
    assert_eq!("New", &*planner.find_user("44").unwrap().username);
}

#[tokio::test]
async fn should_not_sync_when_a_nominator_cant_be_found_as_that_would_reset_the_nomination() {
    let planner = Planner::new().await;
    planner
        .osu
        .respond("GET /api/v2/users/44?key=id", 503, "{}");
    OsuBeatmap {
        title: "New".into(),
        nominations: nominations(&[nomination(44, &["osu"])]),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    let saved = with(
        "1",
        vec![mode_nominated(Gamemode::Osu, "44", "0", true, false)],
    );
    planner.save(saved.clone()).await;
    let service = &planner.services.beatmap_sync;

    assert!(matches!(
        service
            .sync_beatmap(TOKEN, &saved, OsuWait::Background, None)
            .await,
        Err(ServiceError::Osu(OsuError::Unavailable { .. }))
    ));
    assert!(matches!(
        service.sync_beatmap_now(TOKEN, &id("1"), &id("99")).await,
        Err(ServiceError::Osu(OsuError::Unavailable { .. }))
    ));
    assert_eq!(saved, planner.stored("1"));
}

#[tokio::test]
async fn should_tell_when_osu_fails_to_answer_about_a_beatmap() {
    let planner = Planner::new().await;
    planner.save(beatmap("1")).await;
    planner.save(beatmap("2")).await;
    planner.osu.respond("GET /api/v2/beatmapsets/1", 500, "{}");
    planner.osu.respond("GET /api/v2/beatmapsets/2", 401, "{}");
    let service = &planner.services.beatmap_sync;

    assert!(matches!(
        service.sync_beatmap_now(TOKEN, &id("1"), &id("99")).await,
        Err(ServiceError::Osu(OsuError::Unavailable { .. }))
    ));
    assert!(matches!(
        service.sync_beatmap_now(TOKEN, &id("2"), &id("99")).await,
        Err(ServiceError::Osu(OsuError::LoginExpired))
    ));
    assert_eq!(beatmap("1"), planner.stored("1"));
    assert!(history(&planner, "1").await.is_empty());
}

#[tokio::test]
async fn should_not_keep_someone_waiting_long_for_osu() {
    let planner = Planner::new().await;
    users(&planner, &["5"]).await;
    planner.save(beatmap("1")).await;
    OsuBeatmap {
        nominations: nominations(&[nomination(5, &["osu"])]),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    // osu! asks to wait longer than someone would
    planner
        .osu
        .refuse("GET /api/v2/beatmapsets/1", 1, Some("6"));

    assert!(matches!(
        planner
            .services
            .beatmap_sync
            .sync_beatmap_now(TOKEN, &id("1"), &id("99"))
            .await,
        Err(ServiceError::Osu(OsuError::Unavailable { .. }))
    ));
    assert_eq!(beatmap("1"), planner.stored("1"));
}

#[tokio::test]
async fn should_leave_out_a_gamemode_the_planner_does_not_know_when_syncing() {
    let planner = Planner::new().await;
    users(&planner, &["5"]).await;
    OsuBeatmap {
        nominations: nominations(&[nomination(5, &["new-mode"]), nomination(5, &["osu"])]),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "5", "0", true, false)],
        sync(&planner, beatmap("1")).await.gamemodes.to_vec()
    );
}

// The history of BeatmapHistoryTest

#[tokio::test]
async fn should_keep_who_synced_a_beatmap_with_the_status_when_it_changed() {
    let planner = Planner::new().await;
    planner.save(beatmap("1")).await;
    let service = &planner.services.beatmap_sync;
    OsuBeatmap::new(1).respond(&planner.osu);
    service
        .sync_beatmap_now(TOKEN, &id("1"), &id("99"))
        .await
        .unwrap();
    OsuBeatmap {
        ranked: 3,
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    service
        .sync_beatmap_now(TOKEN, &id("1"), &id("99"))
        .await
        .unwrap();

    let synced = |status| BeatmapEvent {
        user_id: Some(id("99")),
        status,
        ..BeatmapEvent::new("1", BeatmapEventType::Synced, planner.now())
    };
    assert_eq!(
        vec![synced(None), synced(Some(BeatmapStatus::Qualified))],
        history(&planner, "1").await
    );
}

/// osu!'s new `last_updated` is news, the tables sort by it: the first sync stores it, the second finds nothing new
#[tokio::test]
async fn should_only_keep_a_sync_in_the_background_when_it_changed_something() {
    let planner = Planner::new().await;
    OsuBeatmap::new(1).respond(&planner.osu);
    let synced = Beatmap {
        date_updated: time("2024-01-01T00:00:00Z"),
        ..beatmap("1")
    };
    planner.save(synced).await;
    let service = &planner.services.beatmap_sync;
    let background = async || {
        let stored = planner.stored("1");
        service
            .sync_beatmap(TOKEN, &stored, OsuWait::Background, None)
            .await
            .unwrap();
    };
    let changes = planner.services.beatmaps.changes();
    let version = changes.version();

    background().await;
    background().await;

    assert_eq!(
        vec![BeatmapEvent::new(
            "1",
            BeatmapEventType::Synced,
            planner.now()
        )],
        history(&planner, "1").await
    );
    assert_eq!(
        time("2024-05-06T07:08:09Z"),
        planner.stored("1").date_updated
    );
    // Marked once, for the first sync
    assert_eq!(vec![id("1")], changes.find_since(version, true));
}

// UtilTest

#[test]
fn should_find_nominations() {
    let none = mode(Gamemode::Osu, "0", "0");
    let first = mode_nominated(Gamemode::Osu, "0", "0", true, false);
    let second = mode_nominated(Gamemode::Osu, "0", "0", false, true);
    let both = mode_nominated(Gamemode::Osu, "0", "0", true, true);
    let all = [&none, &first, &second, &both];

    assert_eq!(
        vec![false, true, true, true],
        all.iter()
            .map(|it| it.has_any_nomination())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        vec![false, false, false, true],
        all.iter()
            .map(|it| it.has_all_nominations())
            .collect::<Vec<_>>()
    );
}

#[test]
fn should_need_two_nominations_for_the_main_gamemode_and_one_for_the_others() {
    let osu_twice = mode_nominated(Gamemode::Osu, "0", "0", true, true);
    let osu_once = mode_nominated(Gamemode::Osu, "0", "0", true, false);
    let taiko_once = mode_nominated(Gamemode::Taiko, "0", "0", false, true);
    let taiko_never = mode(Gamemode::Taiko, "0", "0");
    let of = |gamemodes: &[&BeatmapGamemode], main: Option<&[Gamemode]>| {
        has_enough_nominations(&Beatmap {
            main_gamemodes: main.map(|it| it.to_vec().into()),
            ..with("1", gamemodes.iter().map(|it| (*it).clone()).collect())
        })
    };
    let osu = [Gamemode::Osu];
    let taiko = [Gamemode::Taiko];
    let both = [Gamemode::Osu, Gamemode::Taiko];

    assert!(of(&[&osu_twice], None));
    assert!(!of(&[&osu_once], None));
    assert!(of(&[&osu_twice, &taiko_once], Some(&osu)));
    assert!(!of(&[&osu_twice, &taiko_once], Some(&taiko)));
    assert!(!of(&[&osu_twice, &taiko_never], Some(&osu)));
    assert!(of(&[&osu_twice, &taiko_once], Some(&both)));
    assert!(!of(&[&osu_once, &taiko_once], Some(&both)));
    assert!(of(&[&osu_twice, &taiko_once], None));
    // The main gamemode is not on the planner
    assert!(of(&[&osu_once], Some(&taiko)));
}

fn set(difficulties: &[(&str, u32)], summary: Option<NominationsSummary>) -> Option<Vec<Gamemode>> {
    let beatmaps: Vec<serde_json::Value> = difficulties
        .iter()
        .map(|(mode, mapper)| {
            serde_json::json!({"total_length": 100, "user_id": mapper, "mode": mode, "version": "Hard"})
        })
        .collect();
    let mut set: BeatmapSet = serde_json::from_value(serde_json::json!({
        "id": 1, "title": "Title", "artist": "Artist", "creator": "Host", "user_id": 10, "ranked": 0,
        "last_updated": "1970-01-01T00:00:00Z", "beatmaps": beatmaps,
    }))
    .unwrap();
    set.nominations_summary = summary;
    find_main_gamemodes(&set)
}

#[test]
fn should_find_the_main_gamemode_by_its_difficulties() {
    let osu = ("osu", 10);
    let taiko = ("taiko", 10);
    let guest_taiko = ("taiko", 11);

    assert_eq!(None, set(&[], None));
    assert_eq!(None, set(&[osu, osu], None));
    // The most difficulties
    assert_eq!(Some(vec![Gamemode::Osu]), set(&[osu, osu, taiko], None));
    assert_eq!(
        Some(vec![Gamemode::Taiko]),
        set(&[osu, guest_taiko, guest_taiko], None)
    );
    // Otherwise what the host mapped most of
    assert_eq!(Some(vec![Gamemode::Osu]), set(&[osu, guest_taiko], None));
    // Otherwise what is nominated first
    assert_eq!(
        Some(vec![Gamemode::Osu, Gamemode::Taiko]),
        set(&[osu, taiko], None)
    );
    // What osu! tells is always right
    assert_eq!(
        Some(vec![Gamemode::Mania]),
        set(
            &[osu, osu, taiko],
            Some(NominationsSummary {
                eligible_main_rulesets: Some(vec!["mania".into()]),
                current: None
            })
        )
    );
    assert_eq!(
        Some(vec![Gamemode::Osu]),
        set(&[osu, osu, taiko], Some(NominationsSummary::default()))
    );
}

// Replacing a nominator, which changing a nominator on the planner builds on

fn replaced(
    beatmap: &Beatmap,
    gamemode: Gamemode,
    old: &str,
    new: &str,
) -> Option<Vec<BeatmapGamemode>> {
    replace_nominator(
        beatmap,
        gamemode,
        &id(old),
        &id(new),
        time("2026-01-01T00:00:00Z"),
    )
    .map(|it| it.gamemodes.to_vec())
}

#[test]
fn should_replace_a_nominator_keeping_their_place() {
    let planned = with("1", vec![mode(Gamemode::Osu, "5", "6")]);

    assert_eq!(
        Some(vec![mode(Gamemode::Osu, "7", "6")]),
        replaced(&planned, Gamemode::Osu, "5", "7")
    );
    assert_eq!(
        Some(vec![mode(Gamemode::Osu, "5", "0")]),
        replaced(&planned, Gamemode::Osu, "6", "0")
    );
    assert_eq!(
        Some(time("2026-01-01T00:00:00Z")),
        replace_nominator(
            &planned,
            Gamemode::Osu,
            &id("5"),
            &id("7"),
            time("2026-01-01T00:00:00Z")
        )
        .map(|it| it.date_updated)
    );
    // Already replaced by someone else, or already a nominator
    assert_eq!(None, replaced(&planned, Gamemode::Osu, "8", "7"));
    assert_eq!(None, replaced(&planned, Gamemode::Osu, "5", "6"));
}

#[test]
fn should_add_remove_and_move_gamemodes_when_replacing_a_nominator() {
    let hybrid = with(
        "1",
        vec![
            mode(Gamemode::Osu, "5", "0"),
            mode(Gamemode::Taiko, "6", "0"),
        ],
    );

    // Added at the end
    assert_eq!(
        Some(vec![
            mode(Gamemode::Osu, "5", "0"),
            mode(Gamemode::Taiko, "6", "0"),
            mode(Gamemode::Mania, "7", "0"),
        ]),
        replaced(&hybrid, Gamemode::Mania, "0", "7")
    );
    // The changed gamemode moves to the end
    assert_eq!(
        Some(vec![
            mode(Gamemode::Taiko, "6", "0"),
            mode(Gamemode::Osu, "5", "8")
        ]),
        replaced(&hybrid, Gamemode::Osu, "0", "8")
    );
    // Removed without nominators, unless it is the last one
    assert_eq!(
        Some(vec![mode(Gamemode::Taiko, "6", "0")]),
        replaced(&hybrid, Gamemode::Osu, "5", "0")
    );
    assert_eq!(
        Some(vec![mode(Gamemode::Osu, "0", "0")]),
        replaced(
            &with("1", vec![mode(Gamemode::Osu, "5", "0")]),
            Gamemode::Osu,
            "5",
            "0"
        )
    );
}

/// The Kotlin backend moved the gamemode to the end and stored the beatmap anyway (quirk 3)
#[test]
fn should_change_nothing_when_an_open_spot_stays_open() {
    let hybrid = with(
        "1",
        vec![
            mode(Gamemode::Osu, "5", "0"),
            mode(Gamemode::Taiko, "6", "0"),
        ],
    );

    assert_eq!(None, replaced(&hybrid, Gamemode::Osu, "0", "0"));
    // A gamemode that would only be added to be removed again
    assert_eq!(None, replaced(&hybrid, Gamemode::Mania, "0", "0"));
}
