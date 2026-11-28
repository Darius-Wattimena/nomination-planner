//! The developer tools over HTTP (`DeveloperController`): only the developer may use them (the developer rows of
//! `SecurityApiTest`), and they answer like the recorded steps 121–134 and 273–298 of `contract/recorded/`.

mod auth_support;
mod common;
mod fake_osu;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;

use auth_support::{App, Browser, HOST, assert_answer_like_recorded, contract_dir, recorded};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use bnplanner::auth;
use bnplanner::config::Osu;
use bnplanner::discord::NoDiscord;
use bnplanner::osu::{OsuClient, SystemClock};
use bnplanner::routes::{self, developer};
use bnplanner::service::Services;
use flate2::Compression;
use flate2::write::GzEncoder;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

const ADMIN: &str = "3";
const DEVELOPER: &str = "2369776";

/// The login of the recorded answers with the developer routes, on the seed and a fake osu! answering like `contract/osu/`
struct Developer {
    app: App,
    tools: developer::DeveloperTools,
    browsers: HashMap<&'static str, Browser>,
    _osu: fake_osu::FakeOsu,
}

impl Developer {
    async fn start() -> Self {
        let mut app = App::start().await;
        common::seed::load(&app.db.db).await;
        let osu = fake_osu::FakeOsu::with_contract().await;
        let services = Services::with_osu(
            &app.db.db,
            Arc::new(OsuClient::new(osu.settings())),
            Arc::new(NoDiscord),
            Arc::new(SystemClock),
        )
        .await
        .unwrap();
        let tools = developer::DeveloperTools::new(&services, &app.db.db, &Osu::default())
            .await
            .unwrap();
        let routes = Router::new()
            .merge(routes::login::router())
            .merge(routes::session::router())
            .merge(developer::router(tools.clone()))
            .fallback(auth::extract::not_found);
        app.router = auth::layer(routes, app.auth.clone());

        let mut browsers = HashMap::new();
        browsers.insert("ADMIN", app.log_in(ADMIN).await);
        browsers.insert("DEVELOPER", app.log_in(DEVELOPER).await);
        Developer {
            app,
            tools,
            browsers,
            _osu: osu,
        }
    }

    /// Sends the request of a recorded step as its role
    async fn send(&self, step: u32) -> auth_support::Answer {
        let recorded = recorded(step);
        let request = &recorded["request"];
        let mut uri = request["path"].as_str().unwrap().to_owned();
        if let Some(query) = request["query"].as_str() {
            uri = format!("{uri}?{query}");
        }
        let mut builder = Request::builder()
            .method(request["method"].as_str().unwrap())
            .uri(uri)
            .header(header::HOST, HOST);
        if let Some(browser) = self.browsers.get(recorded["as"].as_str().unwrap()) {
            builder = builder
                .header(
                    header::COOKIE,
                    format!("PLANNER_SESSION={}", browser.cookie),
                )
                .header("X-CSRF-TOKEN", &browser.csrf);
        }
        if let Some(content_type) = request["headers"]["Content-Type"].as_str() {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }
        let body = match &request["body"] {
            Value::Null => Vec::new(),
            Value::String(text) => text.as_bytes().to_vec(),
            Value::Object(body) if body.contains_key("gzippedFile") => gzip(
                &std::fs::read(contract_dir().join(body["gzippedFile"].as_str().unwrap())).unwrap(),
            ),
            Value::Object(body) if body.contains_key("gzippedText") => {
                gzip(body["gzippedText"].as_str().unwrap().as_bytes())
            }
            other => other.to_string().into_bytes(),
        };
        self.app.send(builder, Body::from(body)).await
    }

    async fn assert_like_recorded(&self, step: u32) {
        let answer = self.send(step).await;
        assert_answer_like_recorded(&answer, step, &self.app.osu);
    }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(bytes).unwrap();
    gzip.finish().unwrap()
}

#[tokio::test]
async fn should_only_allow_the_required_role() {
    let developer = Developer::start().await;
    let app = &developer.app;

    for path in ["/v2/developer/import", "/v2/developer/history"] {
        for osu_id in ["1", "2", ADMIN, DEVELOPER] {
            let browser = app.log_in(osu_id).await;
            let answer = app.get(path, Some(&browser)).await;
            if osu_id == DEVELOPER {
                assert_eq!(StatusCode::OK, answer.status, "{osu_id} {path}");
            } else {
                assert_eq!(StatusCode::FORBIDDEN, answer.status, "{osu_id} {path}");
                assert_eq!(
                    "You are not allowed to do this",
                    answer.json()["detail"],
                    "{osu_id} {path}"
                );
            }
        }
        let answer = app.get(path, None).await;
        assert_eq!(StatusCode::UNAUTHORIZED, answer.status, "{path}");
    }
}

#[tokio::test]
async fn should_refuse_everyone_but_the_developer_like_the_recorded_steps() {
    let developer = Developer::start().await;
    for step in 121..=134 {
        developer.assert_like_recorded(step).await;
    }
}

#[tokio::test]
async fn should_export_the_ranked_beatmaps_as_a_gzipped_file() {
    let developer = Developer::start().await;
    let browser = &developer.browsers["DEVELOPER"];
    let request = Request::builder()
        .uri("/v2/developer/export")
        .header(header::HOST, HOST)
        .header(
            header::COOKIE,
            format!("PLANNER_SESSION={}", browser.cookie),
        )
        .body(Body::empty())
        .unwrap();

    // The answer is gzipped, which the answers of the login tests can't hold
    let answer = developer.app.router.clone().oneshot(request).await.unwrap();

    assert_eq!(StatusCode::OK, answer.status());
    let headers = answer.headers().clone();
    assert_eq!("application/gzip", headers[header::CONTENT_TYPE]);
    let today = bnplanner::model::Date::today();
    assert_eq!(
        format!("attachment; filename=\"planner-ranked-{today}.json.gz\""),
        headers[header::CONTENT_DISPOSITION]
    );
    let gzipped = answer.into_body().collect().await.unwrap().to_bytes();
    let mut text = String::new();
    flate2::read::GzDecoder::new(&gzipped[..])
        .read_to_string(&mut text)
        .unwrap();
    let export: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(1, export["version"]);
    assert!(!export["beatmaps"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn should_check_and_import_an_export_like_the_recorded_steps() {
    let developer = Developer::start().await;
    for step in [274, 275, 276, 277, 278, 279, 280] {
        developer.assert_like_recorded(step).await;
    }

    // The import waits while the steps look at it
    let held = developer.tools.transfer.hold().await;
    for step in [282, 283, 284] {
        developer.assert_like_recorded(step).await;
    }
    drop(held);
    developer.tools.transfer.finish().await;
    developer.assert_like_recorded(285).await;
}

#[tokio::test]
async fn should_run_the_ranked_history_import_like_the_recorded_steps() {
    let developer = Developer::start().await;
    let history = &developer.tools.history;
    developer.assert_like_recorded(290).await;

    let held = history.hold().await;
    for step in 291..=295 {
        developer.assert_like_recorded(step).await;
    }
    drop(held);
    history.finish().await;
    developer.assert_like_recorded(296).await;

    let held = history.hold().await;
    developer.assert_like_recorded(297).await;
    drop(held);
    history.finish().await;
    developer.assert_like_recorded(298).await;
}

#[tokio::test]
async fn should_refuse_a_file_larger_than_50_mb() {
    let developer = Developer::start().await;
    let browser = &developer.browsers["DEVELOPER"];
    let request = Request::builder()
        .method("POST")
        .uri("/v2/developer/import")
        .header(header::HOST, HOST)
        .header(
            header::COOKIE,
            format!("PLANNER_SESSION={}", browser.cookie),
        )
        .header("X-CSRF-TOKEN", &browser.csrf)
        .header(header::CONTENT_TYPE, "application/gzip");

    let answer = developer
        .app
        .send(
            request,
            Body::from(vec![b' '; developer::MAX_IMPORT_BYTES + 1]),
        )
        .await;

    assert_eq!(StatusCode::PAYLOAD_TOO_LARGE, answer.status);
}
