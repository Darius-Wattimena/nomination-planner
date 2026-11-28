//! Who may do what: roles, CSRF, CORS, the security headers and `/v2/session`. The Kotlin `SecurityApiTest` and the session
//! tests of `LoginApiTest`, compared with the recorded answers of `contract/recorded/`.

mod auth_support;
mod common;
mod fake_osu;

use std::sync::Arc;
use std::time::Duration;

use auth_support::{
    App, Browser, PLANNER, assert_answer_like_recorded, assert_cookies_like_recorded,
};
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use bnplanner::auth::session::COLLECTION;
use bnplanner::auth::{Auth, InMemoryUsers};
use bnplanner::config::Osu;
use bnplanner::discord::NoDiscord;
use bnplanner::model::{Gamemode, Role, User, UserGamemode};
use bnplanner::osu::{OsuClient, OsuSettings, SystemClock};
use bnplanner::routes::admin::AdminState;
use bnplanner::routes::developer::DeveloperTools;
use bnplanner::routes::{self, AppState};
use bnplanner::service::Services;
use bnplanner::service::reading::ReadingOptions;
use bnplanner::service::weekly_summary::WeeklySummaryService;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// The users each role logs in as, see `contract/README.md`
const VIEWER: &str = "1";
const EDITOR: &str = "2";
const ADMIN: &str = "3";
const DEVELOPER: &str = "2369776";
const PROBATION: &str = "11";
const FORMER: &str = "15";
const RESTRICTED: &str = "16";

// /v2/session

#[tokio::test]
async fn answers_the_session_like_the_recorded_steps() {
    let app = App::start().await;

    let anonymous = app.get("/v2/session", None).await;
    assert_answer_like_recorded(&anonymous, 2, &app.osu);
    assert_cookies_like_recorded(&anonymous, 2);

    for (step, osu_id) in [
        (3, VIEWER),
        (4, EDITOR),
        (5, ADMIN),
        (6, DEVELOPER),
        (7, PROBATION),
        (8, FORMER),
        (9, RESTRICTED),
    ] {
        let browser = app.log_in(osu_id).await;
        let session = app.get("/v2/session", Some(&browser)).await;
        assert_answer_like_recorded(&session, step, &app.osu);
        assert_cookies_like_recorded(&session, step);
        assert_eq!(session.json()["csrfToken"], browser.csrf.as_str());
    }
}

#[tokio::test]
async fn gives_each_session_its_own_csrf_token() {
    let app = App::start().await;
    let phone = app.log_in(EDITOR).await;
    let computer = app.log_in(EDITOR).await;

    assert_ne!(phone.csrf, computer.csrf);
    let swapped = Browser {
        cookie: phone.cookie.clone(),
        csrf: computer.csrf.clone(),
    };
    assert_eq!(
        app.post("/test/viewer", Some(&swapped)).await.status,
        StatusCode::FORBIDDEN
    );
}

// Roles

#[tokio::test]
async fn only_allows_the_required_role() {
    let app = App::start().await;
    let allowed = [
        (VIEWER, ["viewer"].as_slice()),
        (FORMER, &["viewer"]),
        (RESTRICTED, &["viewer"]),
        (PROBATION, &["viewer", "editor"]),
        (EDITOR, &["viewer", "editor"]),
        (ADMIN, &["viewer", "editor", "admin"]),
        (DEVELOPER, &["viewer", "editor", "admin", "developer"]),
    ];

    for (osu_id, allowed) in allowed {
        let browser = app.log_in(osu_id).await;
        for role in ["viewer", "editor", "admin", "developer"] {
            let answer = app.get(&format!("/test/{role}"), Some(&browser)).await;
            if allowed.contains(&role) {
                assert_eq!(
                    answer.status,
                    StatusCode::OK,
                    "{osu_id} may use what needs {role}"
                );
                assert_eq!(answer.body, role);
            } else {
                // Like a viewer adding a beatmap
                assert_answer_like_recorded(&answer, 98, &app.osu);
            }
        }
    }

    for role in ["viewer", "editor", "admin", "developer"] {
        let answer = app.get(&format!("/test/{role}"), None).await;
        assert_answer_like_recorded(&answer, 15, &app.osu);
        assert!(answer.set_cookies().is_empty());
    }
}

#[tokio::test]
async fn uses_the_roles_someone_has_right_now() {
    let app = App::start().await;
    let editor = app.log_in(EDITOR).await;
    assert_eq!(
        app.get("/test/editor", Some(&editor)).await.status,
        StatusCode::OK
    );

    app.users.add(User::new(
        EDITOR,
        "Editor",
        vec![UserGamemode::new(Gamemode::Osu, Role::Mapper)],
    ));
    assert_eq!(
        app.get("/test/editor", Some(&editor)).await.status,
        StatusCode::FORBIDDEN
    );
    let session = app.get("/v2/session", Some(&editor)).await.json();
    assert_eq!(session["permission"]["osuRole"], "Mapper");
}

#[tokio::test]
async fn refuses_an_authorization_header_only_the_session_counts() {
    let app = App::start().await;
    let editor = app.log_in(EDITOR).await;

    for authorization in [
        "Bearer made-up",
        "Bearer access-2",
        format!("Bearer {}", editor.cookie).as_str(),
    ] {
        let request = Request::get("/test/viewer")
            .header(header::HOST, auth_support::HOST)
            .header(header::AUTHORIZATION, authorization);
        let answer = app.send(request, Body::empty()).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{authorization}");
    }
}

// No session without logging in (Kotlin quirk 2, fixed)

#[tokio::test]
async fn makes_no_session_for_anyone_not_logging_in() {
    let app = App::start().await;

    // Steps 10, 13, 14 and 15 answer the same, without the cookies
    let unknown = app.get("/v2/unknown", None).await;
    assert_answer_like_recorded(&unknown, 10, &app.osu);
    let forged = app
        .get("/test/viewer", Some(&Browser::without_token("made-up")))
        .await;
    assert_answer_like_recorded(&forged, 13, &app.osu);
    let forged_like_ours = app
        .get(
            "/test/viewer",
            Some(&Browser::without_token(&"a".repeat(43))),
        )
        .await;
    assert_answer_like_recorded(&forged_like_ours, 13, &app.osu);
    let authorization = app
        .send(
            Request::get("/test/viewer")
                .header(header::HOST, auth_support::HOST)
                .header(header::AUTHORIZATION, "Bearer made-up"),
            Body::empty(),
        )
        .await;
    assert_answer_like_recorded(&authorization, 14, &app.osu);
    let protected = app.get("/test/viewer", None).await;
    assert_answer_like_recorded(&protected, 15, &app.osu);

    let change = app.post("/test/viewer", None).await;
    let session = app.get("/v2/session", None).await;
    let logout = app.post("/v2/logout", None).await;
    let preflight = app
        .send(
            Request::options("/test/viewer")
                .header(header::ORIGIN, "http://localhost:3000")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST"),
            Body::empty(),
        )
        .await;

    for answer in [
        &unknown,
        &forged,
        &forged_like_ours,
        &authorization,
        &protected,
        &change,
        &session,
        &logout,
        &preflight,
    ] {
        assert!(answer.set_cookies().is_empty(), "no cookie: {answer:?}");
    }
    assert_eq!(app.auth.sessions().logged_in(), 0);
    assert_eq!(app.auth.sessions().logins_in_progress(), 0);
    assert!(app.documents(COLLECTION).await.is_empty());
    assert!(app.documents("sessions").await.is_empty());
}

#[tokio::test]
async fn refuses_unknown_paths_like_spring() {
    let app = App::start().await;
    let viewer = app.log_in(VIEWER).await;

    assert_answer_like_recorded(&app.get("/v2/unknown", None).await, 10, &app.osu);
    assert_answer_like_recorded(&app.get("/v2/unknown", Some(&viewer)).await, 11, &app.osu);
}

// CSRF

fn assert_csrf_refused(answer: &auth_support::Answer) {
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
    assert_eq!(
        answer.header("content-type"),
        Some("application/problem+json")
    );
    assert_eq!(answer.json()["detail"], "You are not allowed to do this");
}

#[tokio::test]
async fn only_accepts_changes_with_the_token_of_the_session() {
    let app = App::start().await;
    let editor = app.log_in(EDITOR).await;

    // 403 like any refusal of someone logged in, so the website retries with a new token. The Kotlin backend answered 401
    // with an empty body (quirk 1, steps 138 and 139 in tests/contract/intended.md)
    let without = app
        .post(
            "/test/viewer",
            Some(&Browser::without_token(&editor.cookie)),
        )
        .await;
    assert_csrf_refused(&without);
    assert!(without.set_cookies().is_empty());
    let wrong = Browser {
        cookie: editor.cookie.clone(),
        csrf: "made-up".into(),
    };
    assert_csrf_refused(&app.post("/test/viewer", Some(&wrong)).await);

    let right = app.post("/test/viewer", Some(&editor)).await;
    assert_eq!(right.status, StatusCode::OK);
    assert_eq!(right.body, "changed");

    // Reading needs no token
    let read = app
        .get(
            "/test/viewer",
            Some(&Browser::without_token(&editor.cookie)),
        )
        .await;
    assert_eq!(read.status, StatusCode::OK);

    // Every method that may change something needs it
    for method in ["PUT", "PATCH", "DELETE"] {
        let request = Request::builder()
            .method(method)
            .uri("/test/viewer")
            .header(header::HOST, auth_support::HOST)
            .header(header::COOKIE, format!("PLANNER_SESSION={}", editor.cookie));
        assert_csrf_refused(&app.send(request, Body::empty()).await);
    }

    // Nothing to protect without a session, that is left to the login check
    assert_eq!(
        app.post("/test/viewer", None).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn refuses_changes_of_a_browser_that_is_still_logging_in() {
    let app = App::start().await;
    let start = app.start_login(None, None).await;
    let logging_in = Browser::without_token(&start.cookie().unwrap());

    let answer = app.post("/v2/logout", Some(&logging_in)).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.body, "");
    assert_eq!(app.auth.sessions().logins_in_progress(), 1);
}

#[tokio::test]
async fn reads_the_token_header_whatever_its_case() {
    let app = App::start().await;
    let editor = app.log_in(EDITOR).await;

    for name in ["X-CSRF-TOKEN", "x-csrf-token", "X-Csrf-Token"] {
        let request = Request::post("/test/viewer")
            .header(header::HOST, auth_support::HOST)
            .header(header::COOKIE, format!("PLANNER_SESSION={}", editor.cookie))
            .header(name, &editor.csrf);
        assert_eq!(
            app.send(request, Body::empty()).await.status,
            StatusCode::OK,
            "{name}"
        );
    }
}

// CORS

fn preflight(origin: &str, method: &str, headers: &str) -> axum::http::request::Builder {
    Request::options("/v2/beatmap/101/status")
        .header(header::ORIGIN, origin)
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, method)
        .header(header::ACCESS_CONTROL_REQUEST_HEADERS, headers)
}

#[tokio::test]
async fn answers_cors_like_the_recorded_steps() {
    let app = App::start().await;
    let viewer = app.log_in(VIEWER).await;
    let with_origin = |path: &str, origin: &str, browser: Option<&Browser>| {
        let mut request = Request::get(path)
            .header(header::HOST, auth_support::HOST)
            .header(header::ORIGIN, origin);
        if let Some(browser) = browser {
            request = request
                .header(
                    header::COOKIE,
                    format!("PLANNER_SESSION={}", browser.cookie),
                )
                .header("X-CSRF-TOKEN", &browser.csrf);
        }
        request
    };

    let allowed = app
        .send(
            preflight(
                "http://localhost:3000",
                "PATCH",
                "x-csrf-token,content-type",
            ),
            Body::empty(),
        )
        .await;
    assert_answer_like_recorded(&allowed, 142, &app.osu);
    let other_origin = app
        .send(
            preflight(
                "http://localhost:3001",
                "PATCH",
                "x-csrf-token,content-type",
            ),
            Body::empty(),
        )
        .await;
    assert_answer_like_recorded(&other_origin, 143, &app.osu);
    let other_header = app
        .send(
            preflight("http://localhost:3000", "PATCH", "authorization"),
            Body::empty(),
        )
        .await;
    assert_answer_like_recorded(&other_header, 144, &app.osu);

    // Step 145 with a route there is
    let request = app
        .send(
            with_origin("/test/viewer", "http://localhost:3000", Some(&viewer)),
            Body::empty(),
        )
        .await;
    assert_eq!(request.status, StatusCode::OK);
    let recorded = &auth_support::recorded(145)["response"]["headers"];
    for name in [
        "Access-Control-Allow-Origin",
        "Access-Control-Allow-Credentials",
    ] {
        assert_eq!(request.header(name), recorded[name].as_str(), "{name}");
    }

    let anonymous = app
        .send(
            with_origin("/v2/profile/2/pairing", "http://localhost:3000", None),
            Body::empty(),
        )
        .await;
    assert_answer_like_recorded(&anonymous, 146, &app.osu);
    assert!(anonymous.set_cookies().is_empty());
    let other = app
        .send(
            with_origin(
                "/v2/profile/2/pairing",
                "http://localhost:3001",
                Some(&viewer),
            ),
            Body::empty(),
        )
        .await;
    assert_answer_like_recorded(&other, 147, &app.osu);
}

#[tokio::test]
async fn allows_the_configured_origins_and_methods() {
    let app = App::start().await;

    for origin in [
        "http://localhost:3000",
        "http://localhost:8080",
        "http://LOCALHOST:3000/",
    ] {
        let request =
            preflight(origin, "POST", "x-csrf-token").header(header::HOST, "backend.example");
        let answer = app.send(request, Body::empty()).await;
        assert_eq!(answer.status, StatusCode::OK, "{origin}");
        assert_eq!(answer.header("access-control-allow-origin"), Some(origin));
        assert_eq!(
            answer.header("access-control-allow-credentials"),
            Some("true")
        );
        assert_eq!(
            answer.header("access-control-allow-headers"),
            Some("x-csrf-token")
        );
    }

    let other_method = app
        .send(
            preflight("http://localhost:3000", "TRACE", "x-csrf-token"),
            Body::empty(),
        )
        .await;
    assert_eq!(other_method.status, StatusCode::FORBIDDEN);
    assert_eq!(other_method.body, "Invalid CORS request");

    // The backend's own address is no CORS request
    let same_origin = app
        .send(
            Request::get("/v2/session")
                .header(header::HOST, auth_support::HOST)
                .header(header::ORIGIN, PLANNER),
            Body::empty(),
        )
        .await;
    assert_eq!(same_origin.status, StatusCode::NO_CONTENT);
    assert_eq!(same_origin.header("access-control-allow-origin"), None);
}

// Security headers

#[tokio::test]
async fn adds_the_security_headers_of_spring() {
    let app = App::start().await;

    for answer in [
        app.get("/v2/session", None).await,
        app.get("/v2/unknown", None).await,
    ] {
        assert_eq!(
            answer.header("cache-control"),
            Some("no-cache, no-store, max-age=0, must-revalidate")
        );
        assert_eq!(answer.header("pragma"), Some("no-cache"));
        assert_eq!(answer.header("expires"), Some("0"));
        assert_eq!(answer.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(answer.header("x-frame-options"), Some("DENY"));
        assert_eq!(answer.header("x-xss-protection"), Some("0"));
    }
}

// The routes of the backend

#[tokio::test]
async fn serves_logging_in_next_to_the_other_routes() {
    let app = App::start().await;
    let users = Arc::new(InMemoryUsers::new(auth_support::seed_users()));
    let auth = Auth::new(auth_support::settings(&app.osu), &app.db.db, users)
        .await
        .unwrap();
    let services = Services::with_osu(
        &app.db.db,
        Arc::new(OsuClient::new(OsuSettings {
            base_url: app.osu.url.clone(),
            ..OsuSettings::from_config(&Osu::default())
        })),
        Arc::new(NoDiscord),
        Arc::new(SystemClock),
    )
    .await
    .unwrap();
    let summary = Arc::new(WeeklySummaryService::from_services(&services));
    let reading = Arc::new(bnplanner::service::reading::Reading::new(
        services.beatmaps.clone(),
        services.users.clone(),
        services.events.clone(),
        ReadingOptions::new(Duration::from_millis(400)),
    ));
    let developer = DeveloperTools::new(&services, &app.db.db, &Osu::default())
        .await
        .unwrap();
    let router = routes::router_with_auth(
        AppState {
            db: app.db.db.clone(),
        },
        auth,
        reading,
        &services,
        AdminState::new(&services, summary),
        developer,
    );
    let call = |path: &str| {
        router.clone().oneshot(
            Request::get(path)
                .header(header::HOST, auth_support::HOST)
                .body(Body::empty())
                .unwrap(),
        )
    };

    let health = call("/actuator/health").await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(health.headers()["x-frame-options"], "DENY");
    let body = health.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], br#"{"status":"UP"}"#);

    assert_eq!(
        call("/v2/session").await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call("/oauth2/authorization/osu").await.unwrap().status(),
        StatusCode::FOUND
    );
    assert_eq!(
        call("/v2/planner").await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call("/v2/admin/sync/waiting").await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}
