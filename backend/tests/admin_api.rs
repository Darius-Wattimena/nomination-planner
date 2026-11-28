//! The admin endpoints of `AdminController`: the admin parts of the Kotlin `OtherApiTest`, `HistoryApiTest` and
//! `SecurityApiTest`, and the recorded answers of `contract/` that don't depend on earlier steps.
//!
//! Logging in goes through the login's own fake osu! (`auth_support`), the syncing through the services' fake osu!
//! (`fake_osu`), each on a database of its own.

mod auth_support;
mod common;
mod fake_osu;
mod planner;

use std::sync::Arc;
use std::time::Duration;

use auth_support::{Answer, App, Browser, HOST, assert_answer_like_recorded};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use bnplanner::config::Osu;
use bnplanner::model::{Beatmap, BeatmapStatus, Gamemode};
use bnplanner::routes::admin::AdminState;
use bnplanner::routes::developer::DeveloperTools;
use bnplanner::routes::{self, AppState};
use bnplanner::service::reading::{Reading, ReadingOptions};
use bnplanner::service::weekly_summary::WeeklySummaryService;
use common::planner::{beatmap, mode};
use planner::{OsuBeatmap, Planner};
use serde_json::Value;

const VIEWER: &str = "1";
const EDITOR: &str = "2";
const ADMIN: &str = "3";
const DEVELOPER: &str = "2369776";

/// The backend with the admin routes on the services of `planner`
struct Admin {
    app: App,
    planner: Planner,
}

impl Admin {
    async fn start() -> Self {
        Self::on(Planner::new().await).await
    }

    async fn with_seed() -> Self {
        Self::on(Planner::with_seed().await).await
    }

    async fn on(planner: Planner) -> Self {
        let mut app = App::start().await;
        let summary = Arc::new(WeeklySummaryService::from_services(&planner.services));
        app.router = routes::router_with_auth(
            AppState {
                db: app.db.db.clone(),
            },
            app.auth.clone(),
            Arc::new(Reading::new(
                planner.services.beatmaps.clone(),
                planner.services.users.clone(),
                planner.services.events.clone(),
                ReadingOptions::new(Duration::from_millis(400)),
            )),
            &planner.services,
            AdminState::new(&planner.services, summary),
            DeveloperTools::new(&planner.services, &planner.test.db, &Osu::default())
                .await
                .unwrap(),
        );
        Admin { app, planner }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        browser: Option<&Browser>,
        body: Option<&str>,
    ) -> Answer {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, HOST);
        if let Some(browser) = browser {
            request = request
                .header(
                    header::COOKIE,
                    format!("PLANNER_SESSION={}", browser.cookie),
                )
                .header("X-CSRF-TOKEN", &browser.csrf);
        }
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_owned())
            }
            None => Body::empty(),
        };
        self.app.send(request, body).await
    }

    async fn sync(&self, by: &Browser, path: &str, body: Option<&str>) -> Answer {
        self.call("POST", &format!("/v2/admin/sync/{path}"), Some(by), body)
            .await
    }

    async fn waiting(&self, by: &Browser) -> Answer {
        self.call("GET", "/v2/admin/sync/waiting", Some(by), None)
            .await
    }

    /// The answer queued this many, and the queue is done afterwards
    async fn assert_queued(&self, amount: usize, answer: Answer) {
        assert_eq!(StatusCode::OK, answer.status, "{}", answer.body);
        assert_eq!(Some("application/json"), answer.header("content-type"));
        assert_eq!(serde_json::json!({ "queued": amount }), answer.json());
        self.planner.services.jobs.finish().await;
    }

    async fn assert_like_recorded(&self, step: u32, by: Option<&Browser>) {
        let recorded = auth_support::recorded(step);
        let request = &recorded["request"];
        let path = match request["query"].as_str() {
            Some(query) => format!("{}?{query}", request["path"].as_str().unwrap()),
            None => request["path"].as_str().unwrap().to_owned(),
        };
        let body = request
            .get("body")
            .map(|body| serde_json::to_string(body).unwrap());
        let answer = self
            .call(
                request["method"].as_str().unwrap(),
                &path,
                by,
                body.as_deref(),
            )
            .await;
        assert_answer_like_recorded(&answer, step, &self.app.osu);
        self.planner.services.jobs.finish().await;
    }
}

fn detail(answer: &Answer) -> String {
    answer.json()["detail"].as_str().unwrap().to_owned()
}

// OtherApiTest

/// Every status, by its order from 1, nominated by 2 and 3 and mapped by 1; osu! answers each with the title "Synced"
async fn save_every_status(planner: &Planner) {
    for (index, status) in BeatmapStatus::ALL.iter().enumerate() {
        let id = index as u32 + 1;
        planner
            .save(Beatmap {
                status: *status,
                gamemodes: vec![mode(Gamemode::Osu, "2", "3")].into(),
                mapper_id: "1".into(),
                ..beatmap(&id.to_string())
            })
            .await;
        OsuBeatmap {
            title: "Synced".into(),
            ..OsuBeatmap::new(id)
        }
        .respond(&planner.osu);
    }
}

fn synced(planner: &Planner) -> Vec<String> {
    planner
        .beatmaps()
        .iter()
        .filter(|it| &*it.title == "Synced")
        .map(|it| it.osu_id.to_string())
        .collect()
}

#[tokio::test]
async fn should_sync_pending_beatmaps_in_the_background() {
    let admin = Admin::start().await;
    admin.planner.token();
    save_every_status(&admin.planner).await;
    let by = admin.app.log_in(ADMIN).await;

    admin
        .assert_queued(
            2,
            admin
                .sync(&by, "beatmaps/pending?status=Qualified,Reset", None)
                .await,
        )
        .await;
    assert_eq!(vec!["1", "4"], synced(&admin.planner));
    assert_eq!(Value::from(0), admin.waiting(&by).await.json());
    let api: Vec<_> = admin
        .planner
        .osu
        .requests()
        .into_iter()
        .filter(|it| it.uri.starts_with("/api"))
        .collect();
    assert!(!api.is_empty());
    assert!(
        api.iter()
            .all(|it| it.header("Authorization").as_deref() == Some("Bearer own"))
    );
    admin
        .assert_queued(6, admin.sync(&by, "beatmaps/pending?status=", None).await)
        .await;
    admin
        .assert_queued(6, admin.sync(&by, "beatmaps/pending", None).await)
        .await;
}

#[tokio::test]
async fn should_refuse_to_sync_beatmaps_of_a_status_that_is_not_pending() {
    let admin = Admin::start().await;
    let by = admin.app.log_in(ADMIN).await;

    let answer = admin
        .sync(&by, "beatmaps/pending?status=Qualified,Ranked,Graved", None)
        .await;

    assert_eq!(StatusCode::BAD_REQUEST, answer.status);
    assert_eq!(
        Some("application/problem+json"),
        answer.header("content-type")
    );
    assert_eq!(
        "Not a status of a beatmap in progress: Ranked, Graved",
        detail(&answer)
    );
    let unknown = admin.sync(&by, "beatmaps/pending?status=Other", None).await;
    assert_eq!(StatusCode::BAD_REQUEST, unknown.status);
    assert_eq!(
        "Failed to convert 'status' with value: 'Other'",
        detail(&unknown)
    );
    assert_eq!(Value::from(0), admin.waiting(&by).await.json());
}

#[tokio::test]
async fn should_sync_some_users() {
    let admin = Admin::start().await;
    let planner = &admin.planner;
    planner.token();
    planner.user("1", "Viewer", &[]).await;
    planner.osu.user(1, "Synced 1", "[]");
    planner.osu.user(4, "Synced 4", "[]");
    let by = admin.app.log_in(ADMIN).await;
    let names = || ["1", "4"].map(|id| planner.find_user(id).map(|user| user.username.to_string()));

    admin
        .assert_queued(1, admin.sync(&by, "users/ids", Some(r#"["1","4"]"#)).await)
        .await;
    assert_eq!(
        [Some("Viewer".to_owned()), Some("Synced 4".to_owned())],
        names()
    );
    admin
        .assert_queued(
            0,
            admin
                .sync(&by, "users/ids?force=false", Some(r#"["1"]"#))
                .await,
        )
        .await;
    assert_eq!(Some("Viewer".to_owned()), names()[0]);
    admin
        .assert_queued(
            1,
            admin.sync(&by, "users/ids?force=true", Some("[1]")).await,
        )
        .await;
    assert_eq!(Some("Synced 1".to_owned()), names()[0]);
    let without_body = admin.sync(&by, "users/ids", None).await;
    assert_eq!(StatusCode::BAD_REQUEST, without_body.status);
    assert_eq!("Failed to read request", detail(&without_body));
    // Only logged, not sent to Discord
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_refuse_parameters_spring_cannot_convert() {
    let admin = Admin::start().await;
    let by = admin.app.log_in(ADMIN).await;

    for (path, body, expected) in [
        (
            "users/ids?force=maybe",
            Some("[]"),
            "Failed to convert 'force' with value: 'maybe'",
        ),
        ("users/ids", Some(r#"{"1":2}"#), "Failed to read request"),
        ("users/ids", Some("[{}]"), "Failed to read request"),
        ("users/ids", Some("nope"), "Failed to read request"),
        (
            "beatmaps/missing?days=abc",
            None,
            "Failed to convert 'days' with value: 'abc'",
        ),
        (
            "beatmaps/missing?days=0",
            None,
            "The days to look back are from 1 to 365",
        ),
        (
            "beatmaps/missing?days=366",
            None,
            "The days to look back are from 1 to 365",
        ),
    ] {
        let answer = admin.sync(&by, path, body).await;
        assert_eq!(StatusCode::BAD_REQUEST, answer.status, "{path}");
        assert_eq!(expected, detail(&answer), "{path}");
    }
    // Spring's other ways to write a boolean, and an empty value as none
    for path in [
        "users/ids?force=yes",
        "users/ids?force=OFF",
        "users/ids?force=",
    ] {
        admin
            .assert_queued(0, admin.sync(&by, path, Some("[]")).await)
            .await;
    }
}

#[tokio::test]
async fn should_start_importing_the_missing_beatmaps() {
    let admin = Admin::start().await;
    admin.planner.token();
    let by = admin.app.log_in(ADMIN).await;

    let answer = admin.sync(&by, "beatmaps/missing", None).await;

    assert_eq!(StatusCode::OK, answer.status);
    assert_eq!(serde_json::json!({ "started": true }), answer.json());
    admin.planner.services.jobs.finish().await;
    let calls = admin.planner.osu.calls();
    assert!(
        calls
            .iter()
            .any(|it| it.starts_with("GET /api/v2/beatmapsets/events")),
        "{calls:?}"
    );
    let again = admin.sync(&by, "beatmaps/missing?days=7", None).await;
    assert_eq!(serde_json::json!({ "started": true }), again.json());
    admin.planner.services.jobs.finish().await;
}

#[tokio::test]
async fn should_sync_the_members_of_the_groups() {
    let admin = Admin::with_seed().await;
    for name in ["groups.json", "token.json", "users.json"] {
        admin.planner.osu.load_contract(name, &[]);
    }
    let by = admin.app.log_in(ADMIN).await;

    let answer = admin.sync(&by, "users/groups", None).await;

    assert_eq!(StatusCode::OK, answer.status, "{}", answer.body);
    let queued = answer.json()["queued"].as_u64().unwrap();
    admin.planner.services.jobs.finish().await;
    let calls = admin.planner.osu.calls();
    assert_eq!(
        vec!["GET /groups/7", "GET /groups/28", "GET /groups/32"],
        calls
            .iter()
            .filter(|it| it.starts_with("GET /groups"))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        queued as usize,
        calls
            .iter()
            .filter(|it| it.starts_with("GET /api/v2/users/"))
            .count()
    );
}

#[tokio::test]
async fn should_tell_when_osu_does_not_tell_who_is_in_the_groups() {
    let admin = Admin::start().await;
    let by = admin.app.log_in(ADMIN).await;
    admin.planner.osu.respond("GET /groups/7", 500, "down");

    let answer = admin.sync(&by, "users/groups", None).await;

    assert_eq!(StatusCode::SERVICE_UNAVAILABLE, answer.status);
    assert_eq!(
        "osu! can't be reached right now. Try again in a moment.",
        detail(&answer)
    );
    assert_eq!(Value::from(0), admin.waiting(&by).await.json());
}

// HistoryApiTest

#[tokio::test]
async fn should_preview_the_weekly_summary_for_admins_only() {
    let admin = Admin::with_seed().await;
    let by = admin.app.log_in(ADMIN).await;
    let editor = admin.app.log_in(EDITOR).await;

    let preview = admin
        .call("POST", "/v2/admin/weekly-summary/preview", Some(&by), None)
        .await;

    assert_eq!(StatusCode::OK, preview.status);
    assert!(
        preview
            .header("content-type")
            .unwrap()
            .starts_with("text/plain")
    );
    assert!(
        preview.body.starts_with("# osu!\n**Gone quiet"),
        "{}",
        preview.body
    );
    assert_eq!(
        StatusCode::FORBIDDEN,
        admin
            .call(
                "POST",
                "/v2/admin/weekly-summary/preview",
                Some(&editor),
                None
            )
            .await
            .status
    );
}

// SecurityApiTest

#[tokio::test]
async fn should_only_allow_the_required_role() {
    let admin = Admin::start().await;
    let routes = [
        ("GET", "/v2/admin/sync/waiting", None),
        (
            "POST",
            "/v2/admin/sync/beatmaps/pending?background=true",
            None,
        ),
        ("POST", "/v2/admin/sync/users/ids", Some("[]")),
        ("POST", "/v2/admin/sync/beatmaps/pending", None),
        ("POST", "/v2/admin/weekly-summary/preview", None),
    ];
    let mut browsers = Vec::new();
    for osu_id in [VIEWER, EDITOR, ADMIN, DEVELOPER] {
        browsers.push((osu_id, admin.app.log_in(osu_id).await));
    }

    for (method, path, body) in routes {
        let anonymous = admin.call(method, path, None, body).await;
        assert_eq!(StatusCode::UNAUTHORIZED, anonymous.status, "{path}");
        assert_eq!("", anonymous.body);

        for (osu_id, browser) in &browsers {
            let answer = admin.call(method, path, Some(browser), body).await;
            if [ADMIN, DEVELOPER].contains(osu_id) {
                assert_eq!(
                    StatusCode::OK,
                    answer.status,
                    "{osu_id} {path} {}",
                    answer.body
                );
            } else {
                assert_eq!(StatusCode::FORBIDDEN, answer.status, "{osu_id} {path}");
                assert_eq!("You are not allowed to do this", detail(&answer));
            }
        }
        admin.planner.services.jobs.finish().await;
    }
    assert!(admin.planner.discord.sent().is_empty());
}

// The recorded answers

#[tokio::test]
async fn answers_like_the_recorded_refusals() {
    let admin = Admin::start().await;
    let viewer = admin.app.log_in(VIEWER).await;
    let editor = admin.app.log_in(EDITOR).await;

    for step in [109, 111, 113, 115, 119] {
        admin.assert_like_recorded(step, None).await;
    }
    for step in [110, 112, 114, 116, 120] {
        admin.assert_like_recorded(step, Some(&editor)).await;
    }
    admin.assert_like_recorded(135, Some(&viewer)).await;
}

#[tokio::test]
async fn answers_like_the_recorded_admin_steps_on_the_seed() {
    let admin = Admin::with_seed().await;
    for name in ["token.json", "users.json", "beatmapsets.json"] {
        admin.planner.osu.load_contract(name, &[]);
    }
    let by = admin.app.log_in(ADMIN).await;

    for step in [249, 250, 251, 252, 253, 258, 259, 265, 266] {
        admin.assert_like_recorded(step, Some(&by)).await;
    }
}
