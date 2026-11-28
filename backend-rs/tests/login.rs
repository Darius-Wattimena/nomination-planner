//! Logging in with osu!, staying logged in through the session, and the osu! tokens of logged-in users. The Kotlin
//! `LoginApiTest`, and steps 301 to 310 of `contract/recorded/`.

mod auth_support;
mod common;

use std::time::{Duration, SystemTime};

use auth_support::{
    App, Browser, assert_answer_like_recorded, assert_cookies_like_recorded, eventually,
};
use axum::http::StatusCode;
use bnplanner::auth::session::{COLLECTION, SESSION_LIFETIME};
use bnplanner::model::{Gamemode, Role, User, UserGamemode};
use mongodb::bson::{DateTime, doc};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

// Logging in

#[tokio::test]
async fn logs_in_with_osu_like_the_recorded_login() {
    let app = App::start().await;

    let start = app.start_login(Some("/beatmaps"), None).await;
    assert_answer_like_recorded(&start, 301, &app.osu);
    assert_cookies_like_recorded(&start, 301);
    let started = start.cookie().unwrap();
    assert_eq!(app.auth.sessions().logins_in_progress(), 1);
    assert!(
        app.documents(COLLECTION).await.is_empty(),
        "a login in progress isn't stored"
    );

    app.osu.logs_in("2");
    let back = app.finish_login(&start, Some(&started)).await;
    assert_answer_like_recorded(&back, 302, &app.osu);
    assert_cookies_like_recorded(&back, 302);
    let browser = back.cookie().unwrap();
    assert_ne!(browser, started, "a new session id once logged in");

    // osu! was asked as Spring asks it: the code with the PKCE verifier and the secret in the body, then who logged in
    let requests = app.osu.requests();
    assert_eq!(app.osu.lines(), ["POST /oauth/token", "GET /api/v2/me"]);
    for part in [
        "grant_type=authorization_code",
        "code=code",
        "client_id=14229",
        "client_secret=made-up-secret",
        "code_verifier=",
        "redirect_uri=http%3A%2F%2Flocalhost%3A8080%2Flogin%2Foauth2%2Fcode%2Fosu",
    ] {
        assert!(
            requests[0].body.contains(part),
            "{part} in {}",
            requests[0].body
        );
    }
    assert_eq!(
        requests[1].authorization.as_deref(),
        Some("Bearer access-2")
    );
    assert_eq!(app.users.reports(), ["LoggedIn Editor"]);

    // Step 004 is the session of this user in the recording, step 303 is the same after the steps that changed interests
    let session = app
        .get("/v2/session", Some(&Browser::without_token(&browser)))
        .await;
    assert_answer_like_recorded(&session, 4, &app.osu);

    // The session is stored hashed, the login in progress is gone
    let stored = app.documents(COLLECTION).await;
    assert_eq!(stored.len(), 1);
    assert_ne!(stored[0].get_str("_id").unwrap(), browser);
    assert_eq!(stored[0].get_str("osuId").unwrap(), "2");
    assert_eq!(
        stored[0].get_str("csrfToken").unwrap(),
        session.json()["csrfToken"]
    );
    assert_eq!(app.auth.sessions().logins_in_progress(), 0);

    // The tokens are stored like the Kotlin backend's OsuLoginStore
    let tokens = app.documents("osuLogins").await;
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].get_str("_id").unwrap(), "2");
    assert_eq!(tokens[0].get_str("accessToken").unwrap(), "access-2");
    assert_eq!(tokens[0].get_str("refreshToken").unwrap(), "refresh-2");
    assert!(
        tokens[0].get_array("scopes").unwrap().is_empty(),
        "osu! doesn't tell which scopes it gave"
    );
    let expires_in = tokens[0]
        .get_datetime("expiresAt")
        .unwrap()
        .timestamp_millis()
        - tokens[0]
            .get_datetime("issuedAt")
            .unwrap()
            .timestamp_millis();
    assert_eq!(expires_in, 86_400_000);

    // The cookie of the login in progress is no session
    let before = app
        .get("/v2/session", Some(&Browser::without_token(&started)))
        .await;
    assert_eq!(before.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn only_goes_back_to_a_page_of_the_website() {
    let app = App::start().await;
    app.osu.logs_in("3");

    // Steps 304 and 305
    let start = app.start_login(Some("//elsewhere.example"), None).await;
    assert_answer_like_recorded(&start, 304, &app.osu);
    let back = app.finish_login(&start, start.cookie().as_deref()).await;
    assert_answer_like_recorded(&back, 305, &app.osu);
    assert_cookies_like_recorded(&back, 305);

    for (return_to, page) in [
        (Some("/planner"), "/planner"),
        (Some("/beatmaps?page=2"), "/beatmaps?page=2"),
        (Some("https://elsewhere"), "/"),
        (Some("/\\elsewhere.com"), "/"),
        (Some("/\r\nSet-Cookie: made-up"), "/"),
        (Some(""), "/"),
        (None, "/"),
    ] {
        let start = app.start_login(return_to, None).await;
        let back = app.finish_login(&start, start.cookie().as_deref()).await;
        assert_eq!(
            back.location(),
            format!("http://localhost:3000{page}"),
            "{return_to:?}"
        );
    }
}

#[tokio::test]
async fn refuses_a_callback_with_another_state() {
    let app = App::start().await;
    app.osu.logs_in("2");
    let start = app.start_login(None, None).await;
    let cookie = start.cookie().unwrap();

    let path = "/login/oauth2/code/osu?code=code&state=made-up";
    let forged = app.get(path, Some(&Browser::without_token(&cookie))).await;
    assert_eq!(forged.status, StatusCode::FOUND);
    assert_eq!(forged.location(), "http://localhost:3000/login?failed");
    assert!(forged.set_cookies().is_empty());
    assert!(app.osu.requests().is_empty(), "osu! isn't asked");
    assert_eq!(
        app.users.reports(),
        ["Failed: authorization_request_not_found"]
    );

    // Like Spring, another state leaves the login in progress
    let back = app.finish_login(&start, Some(&cookie)).await;
    assert_eq!(back.location(), "http://localhost:3000/");
}

#[tokio::test]
async fn refuses_a_callback_of_a_login_another_browser_started() {
    let app = App::start().await;
    app.osu.logs_in("2");
    let attacker = app.start_login(None, None).await;
    let victim = app.start_login(None, None).await;

    // The state of one browser's login with the cookie of another: the attacker's login can't be finished by the victim
    let back = app
        .finish_login(&attacker, victim.cookie().as_deref())
        .await;
    assert_eq!(back.location(), "http://localhost:3000/login?failed");
    let without_cookie = app.finish_login(&attacker, None).await;
    assert_eq!(
        without_cookie.location(),
        "http://localhost:3000/login?failed"
    );
    assert!(app.osu.requests().is_empty());
    assert_eq!(app.auth.sessions().logged_in(), 0);
}

#[tokio::test]
async fn uses_a_login_in_progress_only_once() {
    let app = App::start().await;
    app.osu.logs_in("2");
    let start = app.start_login(None, None).await;
    let cookie = start.cookie().unwrap();
    assert_eq!(
        app.finish_login(&start, Some(&cookie)).await.location(),
        "http://localhost:3000/"
    );

    let again = app.finish_login(&start, Some(&cookie)).await;
    assert_eq!(again.location(), "http://localhost:3000/login?failed");
    assert!(again.set_cookies().is_empty());
    assert_eq!(app.osu.lines().len(), 2, "osu! was only asked by the first");
}

#[tokio::test]
async fn goes_back_to_the_website_when_someone_chooses_not_to_log_in() {
    let app = App::start().await;

    // Steps 306 and 307
    let start = app.start_login(None, None).await;
    assert_answer_like_recorded(&start, 306, &app.osu);
    assert_cookies_like_recorded(&start, 306);
    let path = format!(
        "/login/oauth2/code/osu?error=access_denied&state={}",
        start.state()
    );
    let back = app
        .get(
            &path,
            Some(&Browser::without_token(&start.cookie().unwrap())),
        )
        .await;
    assert_answer_like_recorded(&back, 307, &app.osu);
    assert_cookies_like_recorded(&back, 307);

    assert!(app.users.reports().is_empty(), "not worth reporting");
    assert!(app.osu.requests().is_empty());
}

#[tokio::test]
async fn goes_back_to_the_website_when_osu_refuses_the_code() {
    let app = App::start().await;
    app.osu.token_answers(400, r#"{"error":"invalid_grant"}"#);
    let start = app.start_login(None, None).await;

    let back = app.finish_login(&start, start.cookie().as_deref()).await;
    assert_eq!(back.location(), "http://localhost:3000/login?failed");
    assert!(back.set_cookies().is_empty());
    let reports = app.users.reports();
    assert!(
        reports[0].starts_with("Failed: osu! refused"),
        "{reports:?}"
    );
    assert_eq!(app.auth.sessions().logged_in(), 0);
}

#[tokio::test]
async fn does_not_log_in_someone_unknown_when_osu_can_not_tell_more() {
    let app = App::start().await;
    app.osu.logs_in("555");
    let start = app.start_login(None, None).await;
    let cookie = start.cookie().unwrap();

    let back = app.finish_login(&start, Some(&cookie)).await;
    assert_eq!(back.location(), "http://localhost:3000/login?failed");
    assert_eq!(
        app.users.reports(),
        ["Failed: [unknown_user] osu! did not tell who logged in"]
    );
    let session = app
        .get("/v2/session", Some(&Browser::without_token(&cookie)))
        .await;
    assert_eq!(session.status, StatusCode::NO_CONTENT);
    assert!(app.documents("osuLogins").await.is_empty());
}

#[tokio::test]
async fn brings_what_the_planner_knows_up_to_date_with_osu() {
    let app = App::start().await;
    app.users.on_osu(User::new(
        "5",
        "New BN",
        vec![UserGamemode::new(Gamemode::Osu, Role::Nominator)],
    ));

    let browser = app.log_in("5").await;
    let session = app.get("/v2/session", Some(&browser)).await.json();
    assert_eq!(session["user"]["username"], "New BN");
    assert_eq!(session["permission"]["osuRole"], "Nominator");
    assert_eq!(app.users.reports(), ["LoggedIn New BN"]);
}

#[tokio::test]
async fn logging_in_makes_a_new_session_and_ends_the_one_the_browser_had() {
    let app = App::start().await;

    // Someone logged in logging in again keeps their session until they finished
    let first = app.log_in("1").await;
    let start = app.start_login(None, Some(&first)).await;
    assert!(start.set_cookies().is_empty());
    assert_eq!(
        app.get("/v2/session", Some(&first)).await.status,
        StatusCode::OK
    );
    let back = app.finish_login(&start, Some(&first.cookie)).await;
    let second = back.cookie().unwrap();
    assert_ne!(second, first.cookie);
    assert_eq!(
        app.get("/v2/session", Some(&first)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.get("/v2/session", Some(&Browser::without_token(&second)))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        app.documents(COLLECTION).await.len(),
        1,
        "the first session is removed"
    );

    // Session fixation: a cookie someone else started a login with never becomes a logged-in session
    let planted = app.start_login(None, None).await;
    let planted_cookie = planted.cookie().unwrap();
    app.osu.logs_in("2");
    let victim = app
        .finish_login(&planted, Some(&planted_cookie))
        .await
        .cookie()
        .unwrap();
    assert_ne!(victim, planted_cookie);
    let attacker = app
        .get(
            "/v2/session",
            Some(&Browser::without_token(&planted_cookie)),
        )
        .await;
    assert_eq!(attacker.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn sets_the_cookie_secure_when_asked() {
    let app = App::start_with(|settings| settings.secure_cookie = true).await;
    app.osu.logs_in("1");

    let start = app.start_login(None, None).await;
    let cookie = start.cookie().unwrap();
    assert_eq!(
        start.set_cookies(),
        [format!(
            "PLANNER_SESSION={cookie}; Path=/; Secure; HttpOnly; SameSite=Lax"
        )]
    );
    let back = app.finish_login(&start, Some(&cookie)).await;
    let logged_in = back.cookie().unwrap();
    assert_eq!(
        back.set_cookies(),
        [format!(
            "PLANNER_SESSION={logged_in}; Path=/; Secure; HttpOnly; SameSite=Lax"
        )]
    );

    let mut browser = Browser::without_token(&logged_in);
    browser.csrf = app.get("/v2/session", Some(&browser)).await.json()["csrfToken"]
        .as_str()
        .unwrap()
        .to_string();
    let logout = app.post("/v2/logout", Some(&browser)).await;
    assert_eq!(
        logout.set_cookies(),
        [
            "PLANNER_SESSION=; Max-Age=0; Expires=Thu, 1 Jan 1970 00:00:00 GMT; Path=/; Secure; HttpOnly; SameSite=Lax"
        ]
    );
}

#[tokio::test]
async fn answers_an_unfinished_callback_like_an_unknown_page() {
    let app = App::start().await;
    let viewer = app.log_in("1").await;

    let anonymous = app.get("/login/oauth2/code/osu?code=code", None).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let logged_in = app.get("/login/oauth2/code/osu", Some(&viewer)).await;
    assert_eq!(logged_in.status, StatusCode::NOT_FOUND);
}

// Logging out

#[tokio::test]
async fn logs_out_like_the_recorded_logout() {
    let app = App::start().await;
    let viewer = app.log_in("1").await;

    let without_token = app
        .post("/v2/logout", Some(&Browser::without_token(&viewer.cookie)))
        .await;
    // 403, where the Kotlin backend answered 401 (quirk 1, step 140 in tests/contract/intended.md)
    assert_eq!(without_token.status, StatusCode::FORBIDDEN);
    assert_eq!(
        without_token.json()["detail"],
        "You are not allowed to do this"
    );
    assert_eq!(
        app.get("/test/viewer", Some(&viewer)).await.status,
        StatusCode::OK
    );

    let logout = app.post("/v2/logout", Some(&viewer)).await;
    assert_answer_like_recorded(&logout, 308, &app.osu);
    assert_cookies_like_recorded(&logout, 308);

    let after = app.get("/v2/session", Some(&viewer)).await;
    assert_answer_like_recorded(&after, 309, &app.osu);
    assert_eq!(
        app.get("/test/viewer", Some(&viewer)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert!(app.documents(COLLECTION).await.is_empty());
    assert_eq!(
        app.documents("osuLogins").await.len(),
        1,
        "the tokens are shared by their other devices"
    );

    let anonymous = app.post("/v2/logout", None).await;
    assert_answer_like_recorded(&anonymous, 310, &app.osu);
    assert_cookies_like_recorded(&anonymous, 310);
}

// Staying logged in

#[tokio::test]
async fn ends_a_session_after_30_days_without_using_it() {
    let app = App::start().await;
    let viewer = app.log_in("1").await;

    // Using it keeps it
    for _ in 0..3 {
        app.auth.advance_clock(29 * DAY);
        assert_eq!(
            app.get("/test/viewer", Some(&viewer)).await.status,
            StatusCode::OK
        );
    }

    app.auth.advance_clock(30 * DAY + Duration::from_secs(1));
    assert_eq!(
        app.get("/v2/session", Some(&viewer)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.get("/test/viewer", Some(&viewer)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(app.auth.sessions().logged_in(), 0);
}

#[tokio::test]
async fn writes_the_expiry_of_a_session_at_most_once_a_day() {
    let app = App::start().await;
    let viewer = app.log_in("1").await;
    let stored_expiry = || async {
        app.documents(COLLECTION).await[0]
            .get_datetime("expiresAt")
            .unwrap()
            .to_system_time()
    };
    let at_login = stored_expiry().await;
    let lifetime = at_login.duration_since(SystemTime::now()).unwrap();
    assert!(
        lifetime > SESSION_LIFETIME - Duration::from_secs(60),
        "{lifetime:?}"
    );

    app.auth.advance_clock(Duration::from_secs(60 * 60));
    assert_eq!(
        app.get("/test/viewer", Some(&viewer)).await.status,
        StatusCode::OK
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        stored_expiry().await,
        at_login,
        "an hour later nothing is written"
    );

    app.auth.advance_clock(DAY);
    assert_eq!(
        app.get("/test/viewer", Some(&viewer)).await.status,
        StatusCode::OK
    );
    eventually("the expiry is written", || async {
        stored_expiry().await >= at_login + DAY
    })
    .await;
}

#[tokio::test]
async fn keeps_the_sessions_over_a_restart() {
    let mut app = App::start().await;
    let viewer = app.log_in("1").await;
    // One that expired, which MongoDB hasn't removed yet
    app.db
        .db
        .collection(COLLECTION)
        .insert_one(doc! {
            "_id": "expired", "osuId": "2", "username": "Editor", "csrfToken": "token",
            "createdAt": DateTime::now(),
            "expiresAt": DateTime::from_system_time(SystemTime::now() - Duration::from_secs(1)),
        })
        .await
        .unwrap();

    app.restart().await;
    assert_eq!(app.auth.sessions().logged_in(), 1);
    assert_eq!(
        app.post("/test/viewer", Some(&viewer)).await.status,
        StatusCode::OK,
        "with the same CSRF token"
    );
}

#[tokio::test]
async fn forgets_a_login_in_progress_after_30_minutes() {
    let app = App::start().await;
    app.osu.logs_in("1");
    let start = app.start_login(None, None).await;

    app.auth.advance_clock(Duration::from_secs(31 * 60));
    let back = app.finish_login(&start, start.cookie().as_deref()).await;
    assert_eq!(back.location(), "http://localhost:3000/login?failed");
    assert_eq!(app.auth.sessions().logins_in_progress(), 0);
}

#[tokio::test]
async fn treats_someone_the_planner_no_longer_knows_as_not_logged_in() {
    let app = App::start().await;
    let editor = app.log_in("2").await;
    app.users.remove("2");

    assert_eq!(
        app.get("/v2/session", Some(&editor)).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.get("/test/viewer", Some(&editor)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

// The osu! token

#[tokio::test]
async fn asks_osu_with_the_token_of_whoever_is_logged_in() {
    let app = App::start().await;
    let editor = app.log_in("2").await;
    app.osu.forget_requests();

    let token = app.get("/test/token", Some(&editor)).await;
    assert_eq!(token.body, "access-2");
    assert!(
        app.osu.requests().is_empty(),
        "not renewed before it expires"
    );
}

async fn expire_token(app: &App, osu_id: &str) {
    app.db
        .db
        .collection::<mongodb::bson::Document>("osuLogins")
        .update_one(
            doc! { "_id": osu_id },
            doc! { "$set": {
                "issuedAt": DateTime::from_system_time(SystemTime::now() - Duration::from_secs(90_000)),
                "expiresAt": DateTime::from_system_time(SystemTime::now() + Duration::from_secs(30)),
            } },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn renews_the_token_of_osu_once_it_is_about_to_expire() {
    let app = App::start().await;
    let editor = app.log_in("2").await;
    expire_token(&app, "2").await;
    app.osu.forget_requests();

    let token = app.get("/test/token", Some(&editor)).await;
    assert_eq!(token.body, "renewed");
    let requests = app.osu.requests();
    assert_eq!(app.osu.lines(), ["POST /oauth/token"]);
    assert!(
        requests[0].body.contains("grant_type=refresh_token"),
        "{}",
        requests[0].body
    );
    assert!(
        requests[0].body.contains("refresh_token=refresh-2"),
        "{}",
        requests[0].body
    );
    assert!(
        requests[0].body.contains("client_secret=made-up-secret"),
        "{}",
        requests[0].body
    );
    let stored = &app.documents("osuLogins").await[0];
    assert_eq!(stored.get_str("accessToken").unwrap(), "renewed");
    assert_eq!(stored.get_str("refreshToken").unwrap(), "next-refresh");

    assert_eq!(app.get("/test/token", Some(&editor)).await.body, "renewed");
    assert_eq!(app.osu.lines().len(), 1, "renewed once");
}

#[tokio::test]
async fn logs_out_when_osu_no_longer_accepts_the_login() {
    let app = App::start().await;
    let editor = app.log_in("2").await;
    expire_token(&app, "2").await;
    app.osu.token_answers(400, r#"{"error":"invalid_grant"}"#);

    let token = app.get("/test/token", Some(&editor)).await;
    assert_eq!(token.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        token.header("content-type"),
        Some("application/problem+json")
    );
    assert_eq!(token.json()["detail"], "Please log in again");
    assert_eq!(
        app.get("/v2/session", Some(&editor)).await.status,
        StatusCode::NO_CONTENT
    );
    assert!(app.documents("osuLogins").await.is_empty());
}

#[tokio::test]
async fn logs_out_when_the_token_of_osu_is_gone() {
    let app = App::start().await;
    let editor = app.log_in("2").await;
    app.db
        .db
        .collection::<mongodb::bson::Document>("osuLogins")
        .delete_many(doc! {})
        .await
        .unwrap();

    assert_eq!(
        app.get("/test/token", Some(&editor)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.get("/v2/session", Some(&editor)).await.status,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn stays_logged_in_when_osu_can_not_renew_the_token_right_now() {
    let app = App::start().await;
    let editor = app.log_in("2").await;
    expire_token(&app, "2").await;
    app.osu.token_answers(500, "{}");

    let token = app.get("/test/token", Some(&editor)).await;
    assert_eq!(token.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        token.json()["detail"],
        "osu! can't be reached right now. Try again in a moment."
    );
    assert_eq!(
        app.get("/v2/session", Some(&editor)).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.documents("osuLogins").await[0]
            .get_str("refreshToken")
            .unwrap(),
        "refresh-2"
    );
}

#[tokio::test]
async fn shares_the_token_of_osu_between_the_devices_of_someone() {
    let app = App::start().await;
    let phone = app.log_in("2").await;
    let computer = app.log_in("2").await;

    assert_ne!(phone.cookie, computer.cookie);
    assert_eq!(app.documents("osuLogins").await.len(), 1);
    assert_eq!(
        app.get("/test/viewer", Some(&phone)).await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.get("/test/viewer", Some(&computer)).await.status,
        StatusCode::OK
    );
}
