//! The reading endpoints through HTTP, with logging in around them: the reading tests of `BeatmapApiTest` and `OtherApiTest`
//! of the Kotlin backend (beatmaps, the table and count with filters and wrong parameters, pairings, the long-poll).
//!
//! Added: every reading route refuses anyone not logged in, and the ranked feed is sent gzipped with an `ETag`.

mod auth_support;
mod common;

use std::io::Read;
use std::time::{Duration, Instant};

use auth_support::{Answer, App, Browser};
use axum::http::StatusCode;
use bnplanner::TestHooks;
use bnplanner::model::{Beatmap, BeatmapStatus, Gamemode, Id, Time, User};
use bnplanner::store::{BeatmapStore, UserStore};
use common::TestDb;
use common::planner::{beatmap, mode, mode_nominated, updated};
use mongodb::bson::{Document, doc};
use serde_json::{Value, json};

/// The users of `contract/seed/`, without its beatmaps, with these beatmaps
async fn planner_with(beatmaps: Vec<Beatmap>) -> (App, Browser) {
    let db = TestDb::with_seed().await;
    db.db
        .collection::<Document>("beatmaps2")
        .delete_many(doc! {})
        .await
        .unwrap();
    let store = BeatmapStore::load(&db.db).await.unwrap();
    store.insert_many(beatmaps).await.unwrap();
    let app = App::planner(
        db,
        TestHooks {
            ranked_rebuild_every: Some(Duration::ZERO),
            ..Default::default()
        },
    )
    .await;
    let viewer = app.log_in("1").await;
    (app, viewer)
}

/// Mapped by the viewer
fn by_viewer(id: &str) -> Beatmap {
    Beatmap {
        mapper_id: Id::from("1"),
        ..beatmap(id)
    }
}

fn json_of(answer: &Answer) -> Value {
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    serde_json::from_str(&answer.body).unwrap()
}

fn ids(answer: &Answer) -> Vec<String> {
    json_of(answer)
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["osuId"].as_str().unwrap().to_string())
        .collect()
}

fn assert_problem(answer: &Answer, status: u16, detail: &str) {
    assert_eq!(answer.status.as_u16(), status, "{}", answer.body);
    assert_eq!(
        answer.header("content-type"),
        Some("application/problem+json")
    );
    let body: Value = serde_json::from_str(&answer.body).unwrap();
    assert_eq!(body["detail"], detail);
    assert_eq!(body["status"], status);
}

fn expected(id: &str, status: &str) -> Value {
    json!({"osuId": id, "artist": format!("Artist {id}"), "title": format!("Title {id}"), "note": "",
        "mapper": {"osuId": "1", "username": "Viewer", "gamemodes": [{"gamemode": "osu", "role": "Mapper"}]},
        "status": status, "gamemodes": [{"gamemode": "osu", "nominators": [
            {"nominator": {"osuId": "0", "username": "None", "gamemodes": []}, "hasNominated": false},
            {"nominator": {"osuId": "0", "username": "None", "gamemodes": []}, "hasNominated": false}]}],
        "dateAdded": "2024-01-01T10:00:00Z", "dateUpdated": "2024-02-02T11:12:13.456Z"})
}

// Find

#[tokio::test]
async fn should_find_a_beatmap() {
    let (app, viewer) = planner_with(vec![by_viewer("1")]).await;

    assert_eq!(
        json_of(&app.get("/v2/beatmap/1", Some(&viewer)).await),
        expected("1", "Pending")
    );
}

#[tokio::test]
async fn should_find_a_ranked_beatmap_with_nominators() {
    let (app, viewer) = planner_with(vec![Beatmap {
        gamemodes: vec![mode_nominated(Gamemode::Mania, "2", "3", true, false)].into(),
        note: "Notes: \"é\"\nline".into(),
        status: BeatmapStatus::Ranked,
        date_ranked: Some(updated()),
        ..by_viewer("1")
    }])
    .await;

    let mut wanted = expected("1", "Ranked");
    wanted["note"] = json!("Notes: \"é\"\nline");
    wanted["dateRanked"] = json!("2024-02-02T11:12:13.456Z");
    wanted["gamemodes"] = json!([{"gamemode": "mania", "nominators": [
        {"nominator": {"osuId": "2", "username": "Editor", "gamemodes": [{"gamemode": "osu", "role": "Nominator"}]},
            "hasNominated": true},
        {"nominator": {"osuId": "3", "username": "Admin", "gamemodes": [{"gamemode": "mania", "role": "NominationAssessment"}]},
            "hasNominated": false}]}]);
    assert_eq!(
        json_of(&app.get("/v2/beatmap/1", Some(&viewer)).await),
        wanted
    );
}

#[tokio::test]
async fn should_write_whole_seconds_and_restricted_users() {
    let db = TestDb::with_seed().await;
    let users = UserStore::load(&db.db).await.unwrap();
    users
        .save_user(User {
            restricted: Some(true),
            ..User::new("4", "RESTRICTED", Vec::new())
        })
        .await
        .unwrap();
    db.db
        .collection::<Document>("beatmaps2")
        .delete_many(doc! {})
        .await
        .unwrap();
    BeatmapStore::load(&db.db)
        .await
        .unwrap()
        .insert_one(Beatmap {
            mapper_id: Id::from("4"),
            date_updated: "2024-02-02T11:12:00Z".parse().unwrap(),
            ..beatmap("1")
        })
        .await
        .unwrap();
    let app = App::planner(db, TestHooks::default()).await;
    let viewer = app.log_in("1").await;

    let found = json_of(&app.get("/v2/beatmap/1", Some(&viewer)).await);
    assert_eq!(found["dateUpdated"], "2024-02-02T11:12:00Z");
    assert_eq!(found["mapper"]["restricted"], true);
}

#[tokio::test]
async fn should_not_find_a_beatmap_that_is_not_on_the_planner() {
    let (app, viewer) = planner_with(Vec::new()).await;

    assert_problem(
        &app.get("/v2/beatmap/1", Some(&viewer)).await,
        404,
        "Beatmap 1 is not on the planner",
    );
}

#[tokio::test]
async fn should_find_beatmaps() {
    let (app, viewer) = planner_with(vec![
        by_viewer("1"),
        Beatmap {
            status: BeatmapStatus::Ranked,
            ..by_viewer("2")
        },
        Beatmap {
            status: BeatmapStatus::Qualified,
            ..by_viewer("3")
        },
    ])
    .await;

    assert_eq!(
        json_of(
            &app.get(
                "/v2/beatmap/find/table?page=PENDING&pageNumber=1&pageLimit=FIFTY",
                Some(&viewer)
            )
            .await
        ),
        json!([expected("3", "Qualified"), expected("1", "Pending")])
    );
    assert_eq!(
        json_of(
            &app.get(
                "/v2/beatmap/find/table?page=GRAVEYARD&pageNumber=1&pageLimit=FIFTY",
                Some(&viewer)
            )
            .await
        ),
        json!([])
    );
}

#[tokio::test]
async fn should_find_a_table_of_beatmaps() {
    let beatmaps = (1..=25_i64)
        .map(|number| Beatmap {
            date_updated: Time::from_millis(updated().millis() - number * 1000),
            ..by_viewer(&number.to_string())
        })
        .collect();
    let (app, viewer) = planner_with(beatmaps).await;
    let numbers = |range: std::ops::RangeInclusive<i32>| -> Vec<String> {
        range.map(|it| it.to_string()).collect()
    };

    assert_eq!(
        ids(&app
            .get(
                "/v2/beatmap/find/table?page=PENDING&pageNumber=1&pageLimit=TEN",
                Some(&viewer)
            )
            .await),
        numbers(1..=10)
    );
    assert_eq!(
        ids(&app
            .get(
                "/v2/beatmap/find/table?page=PENDING&pageNumber=2&pageLimit=TWENTY",
                Some(&viewer)
            )
            .await),
        numbers(21..=25)
    );
    assert_eq!(
        ids(&app
            .get(
                "/v2/beatmap/find/table?page=PENDING&pageNumber=1&pageLimit=FIFTY",
                Some(&viewer)
            )
            .await),
        numbers(1..=25)
    );
}

#[tokio::test]
async fn should_count_beatmaps() {
    let (app, viewer) = planner_with(vec![
        by_viewer("1"),
        Beatmap {
            status: BeatmapStatus::Ranked,
            ..by_viewer("2")
        },
        Beatmap {
            status: BeatmapStatus::Qualified,
            ..by_viewer("3")
        },
    ])
    .await;

    assert_eq!(
        json_of(
            &app.get("/v2/beatmap/count?page=PENDING", Some(&viewer))
                .await
        ),
        json!(2)
    );
    assert_eq!(
        json_of(
            &app.get("/v2/beatmap/count?page=GRAVEYARD", Some(&viewer))
                .await
        ),
        json!(0)
    );
}

#[tokio::test]
async fn should_filter_beatmaps() {
    let (app, viewer) = planner_with(vec![
        Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "5", "0")].into(),
            artist: "Camellia".into(),
            title: "Ghost & more".into(),
            ..by_viewer("1")
        },
        Beatmap {
            gamemodes: vec![mode(Gamemode::Taiko, "5", "6")].into(),
            mapper: "Camellia".into(),
            status: BeatmapStatus::Nominated,
            ..by_viewer("2")
        },
        Beatmap {
            gamemodes: vec![mode(Gamemode::Mania, "7", "0")].into(),
            title: "どこ".into(),
            status: BeatmapStatus::Qualified,
            ..by_viewer("3")
        },
    ])
    .await;
    let find = async |filter: &str| -> Vec<String> {
        let mut found = ids(&app
            .get(
                &format!(
                    "/v2/beatmap/find/table?page=PENDING&pageNumber=1&pageLimit=FIFTY&{filter}"
                ),
                Some(&viewer),
            )
            .await);
        let count = json_of(
            &app.get(
                &format!("/v2/beatmap/count?page=PENDING&{filter}"),
                Some(&viewer),
            )
            .await,
        );
        assert_eq!(count, json!(found.len()), "{filter}");
        found.sort();
        found
    };

    assert_eq!(find("search=camellia").await, ["1", "2"]);
    assert_eq!(find("search=ghost%20%26%20more").await, ["1"]);
    assert_eq!(find("search=%E3%81%93").await, ["3"]);
    assert_eq!(find("nominators=5").await, ["1", "2"]);
    assert_eq!(find("nominators=6,7").await, ["2", "3"]);
    assert_eq!(find("nominators=6&nominators=7").await, ["2", "3"]);
    assert_eq!(find("gamemodes=osu").await, ["1"]);
    assert_eq!(find("gamemodes=osu,mania").await, ["1", "3"]);
    assert_eq!(find("search=ghost&nominators=5&gamemodes=osu").await, ["1"]);
    // Empty filters are no filters
    assert_eq!(
        find("search=&nominators=&gamemodes=").await,
        ["1", "2", "3"]
    );
    // Filters the website doesn't use are ignored
    assert_eq!(
        find("status=Pending&artist=nobody&missingNominator=osu").await,
        ["1", "2", "3"]
    );
}

#[tokio::test]
async fn should_only_read_enums_in_their_exact_case() {
    let (app, viewer) = planner_with(Vec::new()).await;

    for path in [
        "/v2/beatmap/count?page=pending",
        "/v2/beatmap/count?page=PENDING&gamemodes=OSU",
        "/v2/beatmap/find/table?page=PENDING&pageNumber=1&pageLimit=ten",
        "/v2/planner/former?gamemode=Osu",
    ] {
        assert_eq!(
            app.get(path, Some(&viewer)).await.status,
            StatusCode::BAD_REQUEST,
            "{path}"
        );
    }
}

#[tokio::test]
async fn should_refuse_missing_parameters() {
    let (app, viewer) = planner_with(Vec::new()).await;

    for (path, detail) in [
        (
            "/v2/beatmap/find/table?pageNumber=1&pageLimit=TEN",
            "A required parameter is not present.",
        ),
        (
            "/v2/beatmap/find/table?page=PENDING&pageLimit=TEN",
            "Required parameter 'pageNumber' is not present.",
        ),
        (
            "/v2/beatmap/find/table?page=PENDING&pageNumber=1",
            "Required parameter 'pageLimit' is not present.",
        ),
        ("/v2/beatmap/count", "A required parameter is not present."),
    ] {
        assert_problem(&app.get(path, Some(&viewer)).await, 400, detail);
    }
}

#[tokio::test]
async fn should_refuse_invalid_parameters() {
    let (app, viewer) = planner_with(Vec::new()).await;

    for (path, detail) in [
        (
            "/v2/beatmap/find/table?page=OTHER&pageNumber=1&pageLimit=TEN",
            "Failed to convert 'page' with value: 'OTHER'",
        ),
        (
            "/v2/beatmap/find/table?page=PENDING&pageNumber=a&pageLimit=TEN",
            "Failed to convert 'pageNumber' with value: 'a'",
        ),
        (
            "/v2/beatmap/count?page=PENDING&gamemodes=Other",
            "Failed to convert 'gamemodes' with value: 'Other'",
        ),
        (
            "/v2/beatmap/find/table?page=PENDING&pageNumber=1&pageLimit=HUNDRED",
            "Failed to convert 'pageLimit' with value: 'HUNDRED'",
        ),
        (
            "/v2/planner/former?gamemode=catch",
            "Failed to convert 'gamemode' with value: 'catch'",
        ),
        // Every field of the filter that is wrong
        (
            "/v2/beatmap/count?page=LOVED&gamemodes=catch",
            "Failed to convert 'page' with value: 'LOVED' Failed to convert 'gamemodes' with value: 'catch'",
        ),
    ] {
        assert_problem(&app.get(path, Some(&viewer)).await, 400, detail);
    }
}

#[tokio::test]
async fn should_refuse_unknown_paths_and_methods() {
    let (app, viewer) = planner_with(Vec::new()).await;

    assert_problem(
        &app.get("/v2/unknown", Some(&viewer)).await,
        404,
        "No static resource v2/unknown.",
    );
    assert_problem(
        &app.call("POST", "/v2/beatmap/1", Some(&viewer)).await,
        405,
        "Method 'POST' is not supported.",
    );
    // Logging in comes first
    assert_eq!(
        app.call("POST", "/v2/beatmap/1", None).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn should_refuse_anyone_not_logged_in() {
    let (app, _) = planner_with(vec![by_viewer("1")]).await;

    for path in [
        "/v2/planner",
        "/v2/planner/wait",
        "/v2/planner/former",
        "/v2/planner/ranked",
        "/v2/beatmap/1",
        "/v2/beatmap/1/events",
        "/v2/beatmap/count?page=PENDING",
        "/v2/beatmap/count",
        "/v2/beatmap/find/table?page=PENDING&pageNumber=1&pageLimit=TEN",
        "/v2/profile/1/pairing",
    ] {
        let answer = app.get(path, None).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{path}");
        assert!(answer.body.is_empty(), "{path}");
    }
}

// OtherApiTest

#[tokio::test]
async fn should_find_the_pairing_of_a_user() {
    let (app, viewer) = planner_with(vec![
        Beatmap {
            gamemodes: vec![
                mode(Gamemode::Osu, "2", "3"),
                mode(Gamemode::Mania, "0", "2"),
            ]
            .into(),
            ..beatmap("1")
        },
        Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "1", "2")].into(),
            status: BeatmapStatus::Ranked,
            ..beatmap("2")
        },
        Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "2", "3")].into(),
            status: BeatmapStatus::Graved,
            ..beatmap("3")
        },
    ])
    .await;

    assert_eq!(
        json_of(&app.get("/v2/profile/2/pairing", Some(&viewer)).await),
        json!([{"osuId": "3", "name": "Admin", "pairingPending": 1, "pairingRanked": 0, "pairingGraved": 1},
            {"osuId": "1", "name": "Viewer", "pairingPending": 0, "pairingRanked": 1, "pairingGraved": 0}])
    );
    assert_eq!(
        json_of(&app.get("/v2/profile/99/pairing", Some(&viewer)).await),
        json!([])
    );
}

#[tokio::test]
async fn should_answer_when_nothing_changed_for_a_while() {
    let (app, viewer) = planner_with(Vec::new()).await;
    let token = json_of(&app.get("/v2/planner", Some(&viewer)).await)["token"]
        .as_str()
        .unwrap()
        .to_string();

    let start = Instant::now();
    let update = json_of(
        &app.get(&format!("/v2/planner/wait?since={token}"), Some(&viewer))
            .await,
    );
    assert!(
        start.elapsed() >= Duration::from_millis(350),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(update["token"], token);
    assert_eq!(update["beatmaps"], json!([]));
}

#[tokio::test]
async fn should_answer_as_soon_as_something_changed() {
    let (app, viewer) = planner_with(vec![by_viewer("1")]).await;
    let token = json_of(&app.get("/v2/planner", Some(&viewer)).await)["token"]
        .as_str()
        .unwrap()
        .to_string();
    let reading = app.reading.clone().unwrap();

    let path = format!("/v2/planner/wait?since={token}");
    let (answer, _) = tokio::join!(app.get(&path, Some(&viewer)), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        reading
            .beatmaps
            .update(Beatmap {
                note: "changed".into(),
                ..by_viewer("1")
            })
            .await
            .unwrap();
    });
    let changed = json_of(&answer)["beatmaps"].clone();
    assert_eq!(changed.as_array().unwrap().len(), 1);
    assert_eq!(changed[0]["id"], "1");
    assert_eq!(changed[0]["note"], "changed");
}

// The ranked feed

#[tokio::test]
async fn should_send_the_ranked_feed_gzipped_with_an_etag() {
    let (app, viewer) = planner_with(vec![Beatmap {
        status: BeatmapStatus::Ranked,
        ..by_viewer("1")
    }])
    .await;

    let gzipped = app
        .get_with(
            "/v2/planner/ranked",
            Some(&viewer),
            &[("Accept-Encoding", "gzip, deflate, br")],
        )
        .await;
    assert_eq!(gzipped.status, StatusCode::OK);
    assert_eq!(gzipped.header("content-encoding"), Some("gzip"));
    assert_eq!(gzipped.header("content-type"), Some("application/json"));
    assert_eq!(gzipped.header("vary"), Some("Accept-Encoding"));
    let mut json = String::new();
    flate2::read::GzDecoder::new(&gzipped.bytes[..])
        .read_to_string(&mut json)
        .unwrap();
    let feed: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(feed["isComplete"], true);
    assert_eq!(feed["beatmaps"][0]["i"], "1");
    let etag = gzipped.header("etag").unwrap().to_string();

    // A browser that doesn't take gzip gets the same as it is
    let plain = app.get("/v2/planner/ranked", Some(&viewer)).await;
    assert_eq!(plain.header("content-encoding"), None);
    assert_eq!(plain.body, json);
    assert_eq!(plain.header("etag"), Some(etag.as_str()));
    let refused = app
        .get_with(
            "/v2/planner/ranked",
            Some(&viewer),
            &[("Accept-Encoding", "gzip;q=0")],
        )
        .await;
    assert_eq!(refused.header("content-encoding"), None);

    // A browser that has it already
    let unchanged = app
        .get_with(
            "/v2/planner/ranked",
            Some(&viewer),
            &[("If-None-Match", &etag)],
        )
        .await;
    assert_eq!(unchanged.status, StatusCode::NOT_MODIFIED);
    assert!(unchanged.bytes.is_empty());

    // Until a ranked beatmap changes
    app.reading
        .clone()
        .unwrap()
        .beatmaps
        .update(Beatmap {
            status: BeatmapStatus::Ranked,
            ..by_viewer("2")
        })
        .await
        .unwrap();
    let changed = app
        .get_with(
            "/v2/planner/ranked",
            Some(&viewer),
            &[("If-None-Match", &etag)],
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK);
    assert_ne!(changed.header("etag"), Some(etag.as_str()));

    // What changed since is plain JSON
    let since = json_of(&changed)["token"].as_str().unwrap().to_string();
    let update = app
        .get_with(
            &format!("/v2/planner/ranked?since={since}"),
            Some(&viewer),
            &[("Accept-Encoding", "gzip")],
        )
        .await;
    assert_eq!(update.header("content-encoding"), None);
    assert_eq!(json_of(&update)["isComplete"], false);
}
