//! The changing endpoints through HTTP, with logging in around them: the changing tests of `BeatmapApiTest`, `OtherApiTest`
//! (interests) and the changing rows of `SecurityApiTest` of the Kotlin backend.
//!
//! Added: changes show in the planner and ranked feeds and wake the long-poll, as they share the stores, and a change that
//! changes nothing (quirk 3) wakes nobody.

mod auth_support;
mod common;

use std::time::{Duration, Instant};

use auth_support::{Answer, App, Browser, browser_request};
use axum::body::Body;
use axum::http::StatusCode;
use bnplanner::TestHooks;
use bnplanner::model::{Beatmap, BeatmapStatus, Gamemode, Id};
use bnplanner::store::BeatmapStore;
use common::TestDb;
use common::planner::{beatmap, mode, updated};
use mongodb::bson::{Document, doc};
use serde_json::{Value, json};

const VIEWER: &str = "1";
const EDITOR: &str = "2";
const ADMIN: &str = "3";
const DEVELOPER: &str = "2369776";

/// The users of `contract/seed/`, without its beatmaps, with these beatmaps
async fn planner_with(beatmaps: Vec<Beatmap>) -> App {
    let db = TestDb::with_seed().await;
    db.db
        .collection::<Document>("beatmaps2")
        .delete_many(doc! {})
        .await
        .unwrap();
    let store = BeatmapStore::load(&db.db).await.unwrap();
    store.insert_many(beatmaps).await.unwrap();
    App::planner(
        db,
        TestHooks {
            ranked_rebuild_every: Some(Duration::ZERO),
            ..Default::default()
        },
    )
    .await
}

/// Mapped by the viewer
fn by_viewer(id: &str) -> Beatmap {
    Beatmap {
        mapper_id: Id::from("1"),
        ..beatmap(id)
    }
}

/// A request with a body of this type, and the CSRF token of the browser
async fn send(
    app: &App,
    browser: Option<&Browser>,
    method: &str,
    path: &str,
    body: Option<(&str, &str)>,
) -> Answer {
    let mut request = browser_request(method, path, browser);
    if let Some(browser) = browser {
        request = request.header("X-CSRF-TOKEN", &browser.csrf);
    }
    let body = match body {
        Some((content_type, body)) => {
            request = request.header("Content-Type", content_type);
            Body::from(body.to_owned())
        }
        None => Body::empty(),
    };
    app.send(request, body).await
}

async fn add(app: &App, editor: &Browser, body: &str) -> Answer {
    send(
        app,
        Some(editor),
        "POST",
        "/v2/beatmap/add",
        Some(("application/json", body)),
    )
    .await
}

async fn patch(app: &App, by: &Browser, path: &str) -> Answer {
    send(app, Some(by), "PATCH", &format!("/v2/beatmap/{path}"), None).await
}

async fn note(app: &App, by: &Browser, id: &str, content_type: &str, note: &str) -> Answer {
    send(
        app,
        Some(by),
        "PATCH",
        &format!("/v2/beatmap/{id}/note"),
        Some((content_type, note)),
    )
    .await
}

fn json_of(answer: &Answer) -> Value {
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    serde_json::from_str(&answer.body).unwrap()
}

fn assert_problem(answer: &Answer, status: u16, title: &str, detail: &str) {
    assert_eq!(answer.status.as_u16(), status, "{}", answer.body);
    assert_eq!(
        answer.header("content-type"),
        Some("application/problem+json")
    );
    assert_eq!(
        json!({"detail": detail, "status": status, "title": title}),
        serde_json::from_str::<Value>(&answer.body).unwrap()
    );
}

fn assert_bad_request(answer: &Answer, detail: &str) {
    assert_problem(answer, 400, "Bad Request", detail);
}

fn assert_empty(answer: &Answer, status: StatusCode) {
    assert_eq!(answer.status, status, "{}", answer.body);
    assert_eq!(answer.body, "");
    assert_eq!(answer.header("content-type"), None);
}

/// The nominators of each gamemode, like `osu [2, 0]`
fn nominators(answer: &Answer) -> Vec<String> {
    json_of(answer)["gamemodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gamemode| {
            let ids: Vec<&str> = gamemode["nominators"]
                .as_array()
                .unwrap()
                .iter()
                .map(|it| it["nominator"]["osuId"].as_str().unwrap())
                .collect();
            format!(
                "{} [{}]",
                gamemode["gamemode"].as_str().unwrap(),
                ids.join(", ")
            )
        })
        .collect()
}

fn stored(app: &App, id: &str) -> Option<std::sync::Arc<Beatmap>> {
    app.services
        .as_ref()
        .unwrap()
        .beatmaps
        .find_by_id(&Id::from(id))
}

/// osu! knows beatmap set `id`, by the viewer
fn osu_beatmap(app: &App, id: u32, title: &str, ranked: i32, user_id: u32) {
    app.osu.respond(
        &format!("GET /api/v2/beatmapsets/{id}"),
        200,
        &format!(
            r#"{{"id":{id},"artist":"Artist {id}","title":"{title}","creator":"Viewer","user_id":{user_id},"ranked":{ranked},
"ranked_date":null,"last_updated":"2024-05-06T07:08:09Z","current_nominations":[],"beatmaps":[]}}"#
        ),
    );
}

/// The beatmap as answered, mapped by the viewer and without nominators
fn expected(id: &str, status: &str) -> Value {
    json!({"osuId": id, "artist": format!("Artist {id}"), "title": format!("Title {id}"), "note": "",
        "mapper": {"osuId": "1", "username": "Viewer", "gamemodes": [{"gamemode": "osu", "role": "Mapper"}]},
        "status": status, "gamemodes": [{"gamemode": "osu", "nominators": [
            {"nominator": {"osuId": "0", "username": "None", "gamemodes": []}, "hasNominated": false},
            {"nominator": {"osuId": "0", "username": "None", "gamemodes": []}, "hasNominated": false}]}],
        "dateAdded": "2024-01-01T10:00:00Z", "dateUpdated": "2024-02-02T11:12:13.456Z"})
}

// Add

#[tokio::test]
async fn should_add_a_beatmap() {
    let app = planner_with(Vec::new()).await;
    let editor = app.log_in(EDITOR).await;
    osu_beatmap(&app, 1, "Title 1", 0, 1);
    app.osu.forget_requests();

    let answer = add(&app, &editor, r#"{"osuId":"1","gamemodes":["osu"]}"#).await;

    let added = json_of(&answer);
    let date_added = added["dateAdded"].as_str().unwrap().to_owned();
    assert_eq!(added["dateUpdated"], date_added);
    let mut expected = expected("1", "Pending");
    expected["dateAdded"] = json!(date_added);
    expected["dateUpdated"] = json!(date_added);
    assert_eq!(expected, added);
    let requests = app.osu.requests();
    assert_eq!(1, requests.len(), "{requests:?}");
    assert_eq!(
        Some(format!("Bearer access-{EDITOR}")),
        requests[0].authorization
    );
    assert!(stored(&app, "1").is_some());
}

#[tokio::test]
async fn should_accept_a_numeric_id_and_unknown_details_when_adding() {
    let app = planner_with(Vec::new()).await;
    let editor = app.log_in(EDITOR).await;
    osu_beatmap(&app, 1, "Title 1", 0, 1);

    let answer = add(
        &app,
        &editor,
        r#"{"osuId":1,"gamemodes":["osu"],"unknown":true}"#,
    )
    .await;

    assert_eq!(StatusCode::OK, answer.status, "{}", answer.body);
    assert!(stored(&app, "1").is_some());
}

#[tokio::test]
async fn should_find_an_unknown_mapper_when_adding() {
    let app = planner_with(Vec::new()).await;
    let editor = app.log_in(EDITOR).await;
    osu_beatmap(&app, 1, "Title 1", 0, 77);
    app.osu.respond(
        "GET /api/v2/users/77?key=id",
        200,
        r#"{"id":77,"username":"New","groups":[]}"#,
    );

    let answer = add(&app, &editor, r#"{"osuId":"1","gamemodes":["osu"]}"#).await;

    assert_eq!(json_of(&answer)["mapper"]["username"], "New");
}

#[tokio::test]
async fn should_not_add_a_beatmap_that_is_already_on_the_planner() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let editor = app.log_in(EDITOR).await;
    app.osu.forget_requests();

    assert_problem(
        &add(&app, &editor, r#"{"osuId":"1","gamemodes":["osu"]}"#).await,
        409,
        "Conflict",
        "Beatmap 1 is already on the planner",
    );
    assert!(app.osu.requests().is_empty());
}

#[tokio::test]
async fn should_only_add_a_beatmap_with_an_id_of_digits_and_a_gamemode() {
    let app = planner_with(Vec::new()).await;
    let editor = app.log_in(EDITOR).await;
    app.osu.forget_requests();

    for id in ["", "1a", "-1", " 1", "1.0"] {
        assert_bad_request(
            &add(
                &app,
                &editor,
                &format!(r#"{{"osuId":"{id}","gamemodes":["osu"]}}"#),
            )
            .await,
            "The id of a beatmap only has digits",
        );
    }
    assert_bad_request(
        &add(&app, &editor, r#"{"osuId":"1","gamemodes":[]}"#).await,
        "A beatmap needs at least one game mode",
    );
    assert!(app.osu.requests().is_empty());
}

#[tokio::test]
async fn should_not_add_a_beatmap_osu_does_not_know() {
    let app = planner_with(Vec::new()).await;
    let editor = app.log_in(EDITOR).await;

    assert_problem(
        &add(&app, &editor, r#"{"osuId":"1","gamemodes":["osu"]}"#).await,
        404,
        "Not Found",
        "osu! doesn't know beatmap 1",
    );
}

#[tokio::test]
async fn should_tell_osu_is_unavailable_when_it_fails_to_answer_about_a_beatmap() {
    let app = planner_with(vec![by_viewer("2")]).await;
    let editor = app.log_in(EDITOR).await;
    app.osu
        .respond("GET /api/v2/beatmapsets/1", 500, r#"{"error":null}"#);
    app.osu
        .respond("GET /api/v2/beatmapsets/2", 502, r#"{"error":null}"#);

    let unavailable = "osu! can't be reached right now. Try again in a moment.";
    assert_problem(
        &add(&app, &editor, r#"{"osuId":"1","gamemodes":["osu"]}"#).await,
        503,
        "Service Unavailable",
        unavailable,
    );
    assert_problem(
        &send(&app, Some(&editor), "POST", "/v2/beatmap/2/sync", None).await,
        503,
        "Service Unavailable",
        unavailable,
    );
    assert!(stored(&app, "1").is_none());
    assert_eq!(by_viewer("2"), *stored(&app, "2").unwrap());
}

#[tokio::test]
async fn should_log_out_when_osu_no_longer_accepts_the_token_for_a_beatmap() {
    let app = planner_with(Vec::new()).await;
    let editor = app.log_in(EDITOR).await;
    app.osu
        .respond("GET /api/v2/beatmapsets/1", 401, r#"{"error":null}"#);

    assert_problem(
        &add(&app, &editor, r#"{"osuId":"1","gamemodes":["osu"]}"#).await,
        401,
        "Unauthorized",
        "Please log in again",
    );
    assert_eq!(
        StatusCode::NO_CONTENT,
        app.get("/v2/session", Some(&editor)).await.status
    );
}

// Nominators

#[tokio::test]
async fn should_update_a_single_nominator() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let editor = app.log_in(EDITOR).await;

    assert_eq!(
        vec!["osu [2, 0]"],
        nominators(&patch(&app, &editor, "1/osu/nominator?old=0&new=2").await)
    );
    assert_eq!(
        vec!["osu [2, 3]"],
        nominators(&patch(&app, &editor, "1/osu/nominator?old=0&new=3").await)
    );
    assert_eq!(
        vec!["osu [2, 3]", "mania [3, 0]"],
        nominators(&patch(&app, &editor, "1/mania/nominator?old=0&new=3").await)
    );
    assert_eq!(
        vec!["osu [2, 3]"],
        nominators(&patch(&app, &editor, "1/mania/nominator?old=3&new=0").await)
    );
    assert_problem(
        &patch(&app, &editor, "2/osu/nominator?old=0&new=2").await,
        404,
        "Not Found",
        "Beatmap 2 is not on the planner",
    );
    // Already replaced by someone else
    assert_problem(
        &patch(&app, &editor, "1/osu/nominator?old=0&new=1").await,
        409,
        "Conflict",
        "Someone else changed the nominators first",
    );
}

#[tokio::test]
async fn should_only_set_a_nominator_the_planner_knows() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let editor = app.log_in(EDITOR).await;

    assert_bad_request(
        &patch(&app, &editor, "1/osu/nominator?old=0&new=99").await,
        "User 99 is unknown to the planner",
    );
    assert_bad_request(
        &patch(&app, &editor, "1/osu/nominator?old=0&new=-1").await,
        "User -1 is unknown to the planner",
    );
    assert_eq!(
        vec!["osu [0, 0]"],
        nominators(&app.get("/v2/beatmap/1", Some(&editor)).await)
    );
}

/// Quirk 3 of `docs/rust-rewrite.md`: the Kotlin backend still moved the time of the last change, woke every planner and sent
/// a message
#[tokio::test]
async fn should_change_nothing_when_an_open_spot_stays_open() {
    let app = planner_with(vec![Beatmap {
        gamemodes: vec![mode(Gamemode::Osu, "2", "0")].into(),
        ..by_viewer("1")
    }])
    .await;
    let editor = app.log_in(EDITOR).await;
    let token = json_of(&app.get("/v2/planner", Some(&editor)).await)["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let answer = patch(&app, &editor, "1/osu/nominator?old=0&new=0").await;

    assert_eq!(vec!["osu [2, 0]"], nominators(&answer));
    assert_eq!(json_of(&answer)["dateUpdated"], "2024-02-02T11:12:13.456Z");
    assert_eq!(updated(), stored(&app, "1").unwrap().date_updated);
    assert_eq!(
        json!([]),
        json_of(&app.get("/v2/beatmap/1/events", Some(&editor)).await)
    );
    // Nobody is woken
    let start = Instant::now();
    let update = json_of(
        &app.get(&format!("/v2/planner/wait?since={token}"), Some(&editor))
            .await,
    );
    assert!(start.elapsed() >= Duration::from_millis(350));
    assert_eq!(json!([]), update["beatmaps"]);
}

// Status

#[tokio::test]
async fn should_update_the_status() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let admin = app.log_in(ADMIN).await;

    assert_empty(
        &patch(&app, &admin, "1/status?new=Graved").await,
        StatusCode::OK,
    );
    assert_eq!(BeatmapStatus::Graved, stored(&app, "1").unwrap().status);
    assert_problem(
        &patch(&app, &admin, "2/status?new=Graved").await,
        404,
        "Not Found",
        "Beatmap 2 is not on the planner",
    );
}

// Note

#[tokio::test]
async fn should_update_the_note() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let editor = app.log_in(EDITOR).await;

    assert_empty(
        &note(
            &app,
            &editor,
            "1",
            "text/plain;charset=UTF-8",
            "New \"note\" é",
        )
        .await,
        StatusCode::OK,
    );
    assert_eq!("New \"note\" é", &*stored(&app, "1").unwrap().note);
    assert_problem(
        &note(&app, &editor, "2", "text/plain", "note").await,
        404,
        "Not Found",
        "Beatmap 2 is not on the planner",
    );
}

#[tokio::test]
async fn should_refuse_a_note_that_is_too_long() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let editor = app.log_in(EDITOR).await;

    assert_empty(
        &note(&app, &editor, "1", "text/plain", &"a".repeat(2000)).await,
        StatusCode::OK,
    );
    assert_bad_request(
        &note(&app, &editor, "1", "text/plain", &"a".repeat(2001)).await,
        "A note has at most 2000 characters",
    );
    // Counted like Kotlin, in UTF-16
    assert_bad_request(
        &note(&app, &editor, "1", "text/plain", &"😀".repeat(1001)).await,
        "A note has at most 2000 characters",
    );
    assert_eq!(2000, stored(&app, "1").unwrap().note.len());
}

#[tokio::test]
async fn should_clear_the_note() {
    let app = planner_with(vec![Beatmap {
        note: "old".into(),
        ..by_viewer("1")
    }])
    .await;
    let editor = app.log_in(EDITOR).await;

    assert_empty(
        &note(&app, &editor, "1", "text/plain", "").await,
        StatusCode::OK,
    );
    assert_eq!("", &*stored(&app, "1").unwrap().note);
}

#[tokio::test]
async fn should_only_accept_a_note_as_plain_text() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let editor = app.log_in(EDITOR).await;

    let answer = note(&app, &editor, "1", "application/json", "\"note\"").await;

    assert_problem(
        &answer,
        415,
        "Unsupported Media Type",
        "Content-Type 'application/json' is not supported.",
    );
    assert_eq!(Some("text/plain"), answer.header("accept"));
    assert_eq!("", &*stored(&app, "1").unwrap().note);
}

// Delete

#[tokio::test]
async fn should_delete_a_beatmap() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let admin = app.log_in(ADMIN).await;

    assert_empty(
        &send(&app, Some(&admin), "DELETE", "/v2/beatmap/1", None).await,
        StatusCode::NO_CONTENT,
    );
    assert!(stored(&app, "1").is_none());
    assert_problem(
        &send(&app, Some(&admin), "DELETE", "/v2/beatmap/1", None).await,
        404,
        "Not Found",
        "Beatmap 1 is not on the planner",
    );
}

// Sync

#[tokio::test]
async fn should_sync_a_beatmap() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let editor = app.log_in(EDITOR).await;
    osu_beatmap(&app, 1, "Synced", 3, 1);
    app.osu.forget_requests();

    let answer = send(&app, Some(&editor), "POST", "/v2/beatmap/1/sync", None).await;

    let mut expected = expected("1", "Qualified");
    expected["title"] = json!("Synced");
    expected["dateUpdated"] = json!("2024-05-06T07:08:09Z");
    assert_eq!(expected, json_of(&answer));
    let requests = app.osu.requests();
    assert_eq!(1, requests.len(), "{requests:?}");
    assert_eq!(
        Some(format!("Bearer access-{EDITOR}")),
        requests[0].authorization
    );
    assert_problem(
        &send(&app, Some(&editor), "POST", "/v2/beatmap/2/sync", None).await,
        404,
        "Not Found",
        "Beatmap 2 is not on the planner",
    );
}

// Invalid requests

#[tokio::test]
async fn should_refuse_missing_parameters() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let admin = app.log_in(ADMIN).await;

    assert_bad_request(
        &patch(&app, &admin, "1/osu/nominator?old=0").await,
        "Required parameter 'new' is not present.",
    );
    assert_bad_request(
        &patch(&app, &admin, "1/osu/nominator?new=0").await,
        "Required parameter 'old' is not present.",
    );
    assert_bad_request(
        &patch(&app, &admin, "1/status").await,
        "Required parameter 'new' is not present.",
    );
}

#[tokio::test]
async fn should_refuse_invalid_parameters() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let admin = app.log_in(ADMIN).await;

    assert_bad_request(
        &patch(&app, &admin, "1/catch/nominator?old=0&new=1").await,
        "Failed to convert 'mode' with value: 'catch'",
    );
    assert_bad_request(
        &patch(&app, &admin, "1/status?new=Approved").await,
        "Failed to convert 'new' with value: 'Approved'",
    );
}

#[tokio::test]
async fn should_refuse_unreadable_bodies() {
    let app = planner_with(Vec::new()).await;
    let editor = app.log_in(EDITOR).await;

    for body in [
        "",
        "{",
        "{}",
        "[]",
        r#"{"osuId":"1"}"#,
        r#"{"osuId":"1","gamemodes":["catch"]}"#,
        "\"nope\"",
    ] {
        assert_bad_request(&add(&app, &editor, body).await, "Failed to read request");
    }
}

#[tokio::test]
async fn should_refuse_unknown_paths_methods_and_content_types() {
    let app = planner_with(Vec::new()).await;
    let editor = app.log_in(EDITOR).await;

    assert_problem(
        &send(&app, Some(&editor), "POST", "/v2/beatmap/1", None).await,
        405,
        "Method Not Allowed",
        "Method 'POST' is not supported.",
    );
    let answer = send(
        &app,
        Some(&editor),
        "POST",
        "/v2/beatmap/add",
        Some(("text/plain;charset=UTF-8", "x")),
    )
    .await;
    assert_problem(
        &answer,
        415,
        "Unsupported Media Type",
        "Content-Type 'text/plain;charset=UTF-8' is not supported.",
    );
    assert_eq!(
        Some("application/json, application/*+json"),
        answer.header("accept")
    );
}

// Interests, OtherApiTest

#[tokio::test]
async fn should_save_the_modes_a_user_is_interested_in() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let viewer = app.log_in(VIEWER).await;
    let interests = |body: &'static str| {
        send(
            &app,
            Some(&viewer),
            "PUT",
            "/v2/profile/me/interests",
            Some(("application/json", body)),
        )
    };

    assert_eq!(
        json!({"osuId":"1","username":"Viewer","gamemodes":[{"gamemode":"osu","role":"Mapper"}],"interests":["osu","mania"]}),
        json_of(&interests(r#"["mania","osu"]"#).await)
    );
    assert_eq!(
        Some(vec![Gamemode::Osu, Gamemode::Mania].into_boxed_slice()),
        app.services
            .as_ref()
            .unwrap()
            .users
            .find_user(&Id::from("1"))
            .unwrap()
            .interests
            .clone()
    );
    // They don't give any permission
    assert_eq!(
        StatusCode::FORBIDDEN,
        note(&app, &viewer, "1", "text/plain", "note").await.status
    );

    assert_eq!(
        json!({"osuId":"1","username":"Viewer","gamemodes":[{"gamemode":"osu","role":"Mapper"}]}),
        json_of(&interests("[]").await)
    );
    for refused in [r#"["other"]"#, r#"{"osu":true}"#, "", "null"] {
        assert_bad_request(&interests(refused).await, "Failed to read request");
    }
}

// SecurityApiTest

/// The role needed, the method, the path and the body with its type
type Row<'a> = (&'a str, &'a str, &'a str, Option<(&'a str, &'a str)>);

#[tokio::test]
async fn should_only_allow_the_required_role() {
    let app = planner_with(Vec::new()).await;
    let browsers = [
        (VIEWER, app.log_in(VIEWER).await),
        (EDITOR, app.log_in(EDITOR).await),
        (ADMIN, app.log_in(ADMIN).await),
        (DEVELOPER, app.log_in(DEVELOPER).await),
    ];
    let json = "application/json";
    let rows: [Row; 7] = [
        (
            "VIEWER",
            "PUT",
            "/v2/profile/me/interests",
            Some((json, "[]")),
        ),
        (
            "EDITOR",
            "POST",
            "/v2/beatmap/add",
            Some((json, r#"{"osuId":"1","gamemodes":["osu"]}"#)),
        ),
        (
            "EDITOR",
            "PATCH",
            "/v2/beatmap/1/osu/nominator?old=0&new=1",
            None,
        ),
        (
            "EDITOR",
            "PATCH",
            "/v2/beatmap/1/note",
            Some(("text/plain", "note")),
        ),
        ("ADMIN", "DELETE", "/v2/beatmap/1", None),
        ("EDITOR", "POST", "/v2/beatmap/1/sync", None),
        ("ADMIN", "PATCH", "/v2/beatmap/1/status?new=Pending", None),
    ];

    for (required, method, path, body) in rows {
        let allowed: &[&str] = match required {
            "VIEWER" => &[VIEWER, EDITOR, ADMIN, DEVELOPER],
            "EDITOR" => &[EDITOR, ADMIN, DEVELOPER],
            _ => &[ADMIN, DEVELOPER],
        };
        assert_eq!(
            StatusCode::UNAUTHORIZED,
            send(&app, None, method, path, body).await.status,
            "anybody {path}"
        );
        for (who, browser) in &browsers {
            let answer = send(&app, Some(browser), method, path, body).await;
            if allowed.contains(who) {
                // Beatmap 1 is not on the planner, which is all right as long as it is allowed
                assert!(
                    [StatusCode::OK, StatusCode::NOT_FOUND].contains(&answer.status),
                    "{who} {path} {} {}",
                    answer.status,
                    answer.body
                );
            } else {
                assert_problem(&answer, 403, "Forbidden", "You are not allowed to do this");
            }
        }
    }
}

// The feeds

#[tokio::test]
async fn should_show_changes_in_the_planner_and_ranked_feeds() {
    let app = planner_with(vec![by_viewer("1"), by_viewer("2")]).await;
    let editor = app.log_in(EDITOR).await;
    let admin = app.log_in(ADMIN).await;
    let planner_token = json_of(&app.get("/v2/planner", Some(&editor)).await)["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let ranked_token = json_of(&app.get("/v2/planner/ranked", Some(&editor)).await)["token"]
        .as_str()
        .unwrap()
        .to_owned();

    note(&app, &editor, "1", "text/plain", "changed").await;
    patch(&app, &admin, "2/status?new=Ranked").await;

    let planner = json_of(
        &app.get(&format!("/v2/planner?since={planner_token}"), Some(&editor))
            .await,
    );
    assert_eq!(
        1,
        planner["beatmaps"].as_array().unwrap().len(),
        "{planner}"
    );
    assert_eq!("1", planner["beatmaps"][0]["id"]);
    assert_eq!("changed", planner["beatmaps"][0]["note"]);
    assert_eq!(json!(["2"]), planner["removed"]);
    let ranked = json_of(
        &app.get(
            &format!("/v2/planner/ranked?since={ranked_token}"),
            Some(&editor),
        )
        .await,
    );
    let ranked_ids: Vec<&Value> = ranked["beatmaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| &it["i"])
        .collect();
    assert_eq!(vec![&json!("2")], ranked_ids, "{ranked}");
}

#[tokio::test]
async fn should_wake_the_long_poll_on_a_change() {
    let app = planner_with(vec![by_viewer("1")]).await;
    let editor = app.log_in(EDITOR).await;
    let token = json_of(&app.get("/v2/planner", Some(&editor)).await)["token"]
        .as_str()
        .unwrap()
        .to_owned();

    let path = format!("/v2/planner/wait?since={token}");
    let start = Instant::now();
    let (answer, changed) = tokio::join!(app.get(&path, Some(&editor)), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        patch(&app, &editor, "1/osu/nominator?old=0&new=2").await
    });

    assert_eq!(StatusCode::OK, changed.status);
    assert!(start.elapsed() < Duration::from_millis(350));
    let update = json_of(&answer);
    assert_eq!("1", update["beatmaps"][0]["id"]);
    assert_eq!(
        json!([{"user": "2"}]),
        update["beatmaps"][0]["modes"][0]["by"]
    );
}
