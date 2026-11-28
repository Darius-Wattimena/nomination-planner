//! What the login tests share: the backend with logging in around a few protected routes, a fake osu!, logging in as a
//! user of `contract/seed/users.json`, and comparing answers with the recorded answers of the Kotlin backend in
//! `contract/recorded/`. Each test file using it starts with `mod common; mod auth_support;`.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bnplanner::auth::{
    self, Admin, Auth, AuthSettings, Authorized, Developer, Editor, InMemoryUsers, Viewer,
};
use bnplanner::config::Config;
use bnplanner::routes;
use http_body_util::BodyExt;
use serde_json::Value;
use tokio::net::TcpListener;
use tower::ServiceExt;

use crate::common::TestDb;

/// The address the requests are sent to, as the browser would
pub const HOST: &str = "localhost:8080";
pub const PLANNER: &str = "http://localhost:8080";

// The fake osu!

#[derive(Clone, Debug)]
pub struct OsuRequest {
    pub line: String,
    pub authorization: Option<String>,
    pub body: String,
}

#[derive(Default)]
struct OsuState {
    /// Who logs in, as `/api/v2/me` answers
    me: Mutex<String>,
    /// What `POST /oauth/token` answers instead of a token
    token_answer: Mutex<Option<(u16, String)>>,
    requests: Mutex<Vec<OsuRequest>>,
    /// Answers of the api set by a test, by request line
    answers: Mutex<std::collections::HashMap<String, (u16, String)>>,
}

/// osu! on a random port, answering like `contract/osu/login.json`: the token `access-{id}` with `refresh-{id}` for whoever
/// logs in, and `renewed` with `next-refresh` for a refresh.
pub struct FakeOsu {
    pub url: String,
    state: Arc<OsuState>,
}

impl FakeOsu {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(OsuState::default());
        let router = Router::new().fallback(answer).with_state(state.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { url, state }
    }

    /// The user osu! tells is logging in
    pub fn logs_in(&self, osu_id: &str) {
        *self.state.me.lock().unwrap() = osu_id.to_string();
    }

    /// `POST /oauth/token` answers this from now on
    pub fn token_answers(&self, status: u16, body: &str) {
        *self.state.token_answer.lock().unwrap() = Some((status, body.to_string()));
    }

    pub fn requests(&self) -> Vec<OsuRequest> {
        self.state.requests.lock().unwrap().clone()
    }

    pub fn lines(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .map(|request| request.line)
            .collect()
    }

    pub fn forget_requests(&self) {
        self.state.requests.lock().unwrap().clear();
    }

    /// Answers a request line (`GET /api/v2/beatmapsets/1`) like this from now on
    pub fn respond(&self, line: &str, status: u16, body: &str) {
        self.state
            .answers
            .lock()
            .unwrap()
            .insert(line.to_string(), (status, body.to_string()));
    }
}

async fn answer(State(state): State<Arc<OsuState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts
        .uri
        .path_and_query()
        .map(|path| path.as_str())
        .unwrap_or("/")
        .to_string();
    let body = String::from_utf8(body.collect().await.unwrap().to_bytes().to_vec()).unwrap();
    state.requests.lock().unwrap().push(OsuRequest {
        line: format!("{} {path}", parts.method),
        authorization: parts
            .headers
            .get(header::AUTHORIZATION)
            .map(|value| value.to_str().unwrap().to_string()),
        body: body.clone(),
    });
    let me = state.me.lock().unwrap().clone();
    let set = state
        .answers
        .lock()
        .unwrap()
        .get(&format!("{} {path}", parts.method))
        .cloned();

    let (status, json) = match set {
        Some(answer) => answer,
        None => match (parts.method.as_str(), path.as_str()) {
        ("POST", "/oauth/token") => match state.token_answer.lock().unwrap().clone() {
            Some(answer) => answer,
            None if body.contains("grant_type=refresh_token") => (
                200,
                r#"{"token_type":"Bearer","expires_in":86400,"access_token":"renewed","refresh_token":"next-refresh"}"#
                    .to_string(),
            ),
            None => (
                200,
                format!(
                    r#"{{"token_type":"Bearer","expires_in":86400,"access_token":"access-{me}","refresh_token":"refresh-{me}"}}"#
                ),
            ),
        },
        ("GET", "/api/v2/me") => (200, format!(r#"{{"id":"{me}","username":"Someone"}}"#)),
        // Looking up who logs in: unavailable, so the planner uses what it knows of them
        ("GET", path) if path.starts_with("/api/v2/users/") => (503, r#"{"error":null}"#.to_string()),
        _ => (404, r#"{"error":null}"#.to_string()),
        },
    };
    (
        StatusCode::from_u16(status).unwrap(),
        [(header::CONTENT_TYPE, "application/json")],
        json,
    )
        .into_response()
}

// The backend

/// The users of the recorded answers, with string ids as stored
pub fn seed_users() -> Vec<bnplanner::model::User> {
    let text = std::fs::read_to_string(contract_dir().join("seed/users.json")).unwrap();
    let documents: Vec<serde_json::Map<String, Value>> = serde_json::from_str(&text).unwrap();
    documents
        .into_iter()
        .map(|mut document| {
            let id = document.remove("_id").unwrap();
            document.insert("osuId".into(), id);
            serde_json::from_value(Value::Object(document)).unwrap()
        })
        .collect()
}

/// A route needing each role, `/test/token` answering the user's osu! token, and the routes of logging in
fn routes_for_tests() -> Router {
    Router::new()
        .route(
            "/test/viewer",
            get(|_: Authorized<Viewer>| async { "viewer" })
                .post(|_: Authorized<Viewer>| async { "changed" }),
        )
        .route(
            "/test/editor",
            get(|_: Authorized<Editor>| async { "editor" }),
        )
        .route("/test/admin", get(|_: Authorized<Admin>| async { "admin" }))
        .route(
            "/test/developer",
            get(|_: Authorized<Developer>| async { "developer" }),
        )
        .route(
            "/test/token",
            get(|login: Authorized<Viewer>| async move { login.access_token().await }),
        )
}

pub struct App {
    pub router: Router,
    pub auth: Auth,
    pub users: Arc<InMemoryUsers>,
    pub osu: FakeOsu,
    pub db: TestDb,
    /// Of the whole planner, see [`App::planner`]
    pub reading: Option<Arc<bnplanner::service::reading::Reading>>,
    /// Of the whole planner, see [`App::planner`]
    pub services: Option<Arc<bnplanner::service::Services>>,
}

/// The settings of the recorded answers (`contract/README.md`)
pub fn settings(osu: &FakeOsu) -> AuthSettings {
    let mut config = Config::default();
    config.osu.client_id = "14229".into();
    config.osu.client_secret = "made-up-secret".into();
    config.osu.base_url = osu.url.clone();
    AuthSettings::from_config(&config)
}

impl App {
    pub async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    pub async fn start_with(change: impl FnOnce(&mut AuthSettings)) -> Self {
        let db = TestDb::new().await;
        let osu = FakeOsu::start().await;
        let mut settings = settings(&osu);
        change(&mut settings);
        let users = Arc::new(InMemoryUsers::new(seed_users()));
        let auth = Auth::new(settings, &db.db, users.clone()).await.unwrap();
        let router = Self::router(&auth);
        Self {
            router,
            auth,
            users,
            osu,
            db,
            reading: None,
            services: None,
        }
    }

    /// The whole planner as `main.rs` starts it, on this database, with the users of the database logging in through the
    /// fake osu!. `auth` and `users` are of their own and unused.
    pub async fn planner(db: TestDb, hooks: bnplanner::TestHooks) -> Self {
        let osu = FakeOsu::start().await;
        let mut config = Config::default();
        config.osu.client_id = "14229".into();
        config.osu.client_secret = "made-up-secret".into();
        config.osu.base_url = osu.url.clone();
        config.osu.min_request_interval_millis = 0;
        config.planner.developers = "2369776".into();
        config.planner.wait_millis = 400;
        config.mongodb = crate::common::test_mongo();
        config.mongodb.db = db.name().to_string();
        let planner = bnplanner::build(&config, hooks).await.unwrap();
        let users = Arc::new(InMemoryUsers::default());
        let auth = Auth::new(settings(&osu), &db.db, users.clone())
            .await
            .unwrap();
        Self {
            router: planner.router,
            auth,
            users,
            osu,
            db,
            reading: Some(planner.reading),
            services: Some(planner.services),
        }
    }

    /// A request with headers of its own
    pub async fn get_with(
        &self,
        path: &str,
        browser: Option<&Browser>,
        headers: &[(&str, &str)],
    ) -> Answer {
        let mut request = browser_request("GET", path, browser);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.send(request, Body::empty()).await
    }

    /// Any method, with the CSRF token of the browser
    pub async fn call(&self, method: &str, path: &str, browser: Option<&Browser>) -> Answer {
        let mut request = browser_request(method, path, browser);
        if let Some(browser) = browser {
            request = request.header("X-CSRF-TOKEN", &browser.csrf);
        }
        self.send(request, Body::empty()).await
    }

    pub fn router(auth: &Auth) -> Router {
        let routes = Router::new()
            .merge(routes::login::router())
            .merge(routes::session::router())
            .merge(routes_for_tests())
            .fallback(auth::extract::not_found);
        auth::layer(routes, auth.clone())
    }

    /// Another start of the backend on the same database
    pub async fn restart(&mut self) {
        let auth = Auth::new(settings(&self.osu), &self.db.db, self.users.clone())
            .await
            .unwrap();
        self.router = Self::router(&auth);
        self.auth = auth;
    }

    pub async fn send(&self, request: axum::http::request::Builder, body: Body) -> Answer {
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        Answer::of(response).await
    }

    pub async fn get(&self, path: &str, browser: Option<&Browser>) -> Answer {
        self.send(browser_request("GET", path, browser), Body::empty())
            .await
    }

    /// A change, with the CSRF token of the browser
    pub async fn post(&self, path: &str, browser: Option<&Browser>) -> Answer {
        let mut request = browser_request("POST", path, browser);
        if let Some(browser) = browser {
            request = request.header("X-CSRF-TOKEN", &browser.csrf);
        }
        self.send(request, Body::empty()).await
    }

    pub async fn start_login(&self, return_to: Option<&str>, browser: Option<&Browser>) -> Answer {
        let path = match return_to {
            Some(page) => format!("/oauth2/authorization/osu?returnTo={}", encode(page)),
            None => "/oauth2/authorization/osu".into(),
        };
        self.get(&path, browser).await
    }

    /// osu! sending the browser back with a code
    pub async fn finish_login(&self, start: &Answer, cookie: Option<&str>) -> Answer {
        let path = format!("/login/oauth2/code/osu?code=code&state={}", start.state());
        self.get(&path, cookie.map(Browser::without_token).as_ref())
            .await
    }

    /// Logs in as this user through the fake osu!, like a browser does
    pub async fn log_in(&self, osu_id: &str) -> Browser {
        self.osu.logs_in(osu_id);
        let start = self.start_login(Some("/"), None).await;
        let back = self.finish_login(&start, start.cookie().as_deref()).await;
        assert_eq!(back.status, StatusCode::FOUND);
        assert_eq!(
            back.location(),
            "http://localhost:3000/",
            "{osu_id} logs in"
        );
        let mut browser = Browser::without_token(&back.cookie().expect("a session cookie"));
        let session = self.get("/v2/session", Some(&browser)).await;
        browser.csrf = session.json()["csrfToken"].as_str().unwrap().to_string();
        browser
    }

    /// The documents of a collection
    pub async fn documents(&self, collection: &str) -> Vec<mongodb::bson::Document> {
        use futures_util_lite::collect;
        collect(self.db.db.collection(collection)).await
    }
}

/// Reading a collection without another dependency
mod futures_util_lite {
    use mongodb::Collection;
    use mongodb::bson::{Document, doc};

    pub async fn collect(collection: Collection<Document>) -> Vec<Document> {
        let mut cursor = collection.find(doc! {}).await.unwrap();
        let mut documents = Vec::new();
        while cursor.advance().await.unwrap() {
            documents.push(cursor.deserialize_current().unwrap());
        }
        documents
    }
}

pub fn browser_request(
    method: &str,
    path: &str,
    browser: Option<&Browser>,
) -> axum::http::request::Builder {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, HOST);
    if let Some(browser) = browser {
        request = request.header(
            header::COOKIE,
            format!("PLANNER_SESSION={}", browser.cookie),
        );
    }
    request
}

/// Percent-encodes a query value
pub fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// A browser: its session cookie and the CSRF token `/v2/session` gave it
#[derive(Clone, Debug)]
pub struct Browser {
    pub cookie: String,
    pub csrf: String,
}

impl Browser {
    pub fn without_token(cookie: &str) -> Self {
        Self {
            cookie: cookie.to_string(),
            csrf: String::new(),
        }
    }
}

/// An answer of the backend
#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// As text, anything that isn't UTF-8 replaced
    pub body: String,
    pub bytes: Vec<u8>,
}

impl Answer {
    async fn of(response: Response) -> Self {
        let status = response.status();
        let headers = response.headers().clone();
        let body: Bytes = response.into_body().collect().await.unwrap().to_bytes();
        Self {
            status,
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
            bytes: body.to_vec(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|value| value.to_str().unwrap())
    }

    pub fn set_cookies(&self) -> Vec<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().to_string())
            .collect()
    }

    /// The session id the answer set
    pub fn cookie(&self) -> Option<String> {
        self.set_cookies().iter().find_map(|cookie| {
            let value = cookie.strip_prefix("PLANNER_SESSION=")?.split(';').next()?;
            (!value.is_empty()).then(|| value.to_string())
        })
    }

    pub fn location(&self) -> &str {
        self.header("location").expect("a Location")
    }

    /// The OAuth state in the `Location` to osu!
    pub fn state(&self) -> String {
        let location = self.location();
        let start = location.find("&state=").expect("a state") + "&state=".len();
        location[start..].split('&').next().unwrap().to_string()
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("JSON: {}", self.body))
    }
}

// The recorded answers

pub fn contract_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../contract")
}

/// The recorded step with this number
pub fn recorded(step: u32) -> Value {
    let prefix = format!("{step:03}-");
    let dir = contract_dir().join("recorded");
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(&prefix)
        })
        .unwrap_or_else(|| panic!("step {step} is recorded"));
    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
}

/// Compares an answer with the recorded answer of a step: status, content type, body, and the recorded headers but
/// `Set-Cookie`, which `assert_cookies_like_recorded` compares where the answers should match (anonymous requests set no
/// cookie on purpose, see Kotlin quirk 2). Placeholders like `<csrf>` match anything.
pub fn assert_answer_like_recorded(answer: &Answer, step: u32, osu: &FakeOsu) {
    let recorded = recorded(step);
    let expected = &recorded["response"];
    assert_eq!(
        answer.status.as_u16(),
        expected["status"].as_u64().unwrap() as u16,
        "status of step {step}"
    );
    assert_eq!(
        answer.header("content-type"),
        expected["contentType"].as_str(),
        "content type of step {step}"
    );

    match &expected["body"] {
        Value::String(text) => assert_eq!(&answer.body, text, "body of step {step}"),
        body => assert_json_like(&answer.json(), body, &format!("body of step {step}")),
    }

    for (name, value) in expected["headers"].as_object().unwrap() {
        if name == "Set-Cookie" {
            continue;
        }
        let actual = answer
            .header(name)
            .unwrap_or_else(|| panic!("header {name} of step {step} is there"));
        let pattern = value
            .as_str()
            .unwrap()
            .replace("<osu>", &osu.url)
            .replace("<planner>", PLANNER);
        assert!(
            matches(&pattern, actual),
            "header {name} of step {step}: {actual} is not like {pattern}"
        );
    }
    for name in [
        "location",
        "access-control-allow-origin",
        "access-control-allow-methods",
        "access-control-allow-headers",
        "access-control-allow-credentials",
    ] {
        let recorded_it = expected["headers"]
            .as_object()
            .unwrap()
            .keys()
            .any(|key| key.eq_ignore_ascii_case(name));
        assert!(
            recorded_it || answer.header(name).is_none(),
            "no {name} in step {step}"
        );
    }
}

/// The `Set-Cookie` headers are the recorded ones of `PLANNER_SESSION` (Tomcat's `JSESSIONID` is never set)
pub fn assert_cookies_like_recorded(answer: &Answer, step: u32) {
    let recorded = recorded(step);
    let expected: Vec<String> = recorded["response"]["headers"]["Set-Cookie"]
        .as_array()
        .map(|cookies| {
            cookies
                .iter()
                .map(|cookie| cookie.as_str().unwrap().to_string())
                .filter(|cookie| cookie.starts_with("PLANNER_SESSION"))
                .collect()
        })
        .unwrap_or_default();
    let actual = answer.set_cookies();
    assert_eq!(
        actual.len(),
        expected.len(),
        "cookies of step {step}: {actual:?}"
    );
    for (actual, expected) in actual.iter().zip(&expected) {
        assert!(
            matches(expected, actual),
            "cookie of step {step}: {actual} is not like {expected}"
        );
    }
}

/// JSON equal to the recorded JSON, where a placeholder string matches any string
pub fn assert_json_like(actual: &Value, expected: &Value, what: &str) {
    match (actual, expected) {
        (Value::String(_), Value::String(pattern))
            if pattern.starts_with('<') && pattern.ends_with('>') => {}
        (Value::Object(actual), Value::Object(expected)) => {
            let mut actual_keys: Vec<_> = actual.keys().collect();
            let mut expected_keys: Vec<_> = expected.keys().collect();
            actual_keys.sort();
            expected_keys.sort();
            assert_eq!(actual_keys, expected_keys, "fields of {what}");
            for (key, value) in expected {
                assert_json_like(&actual[key], value, &format!("{what}.{key}"));
            }
        }
        (Value::Array(actual), Value::Array(expected)) => {
            assert_eq!(actual.len(), expected.len(), "length of {what}");
            for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                assert_json_like(actual, expected, &format!("{what}[{index}]"));
            }
        }
        _ => assert_eq!(actual, expected, "{what}"),
    }
}

/// Whether `value` is `pattern` with each `<placeholder>` standing for any text
pub fn matches(pattern: &str, value: &str) -> bool {
    let mut parts = Vec::new();
    let mut rest = pattern;
    while let Some(start) = rest.find('<') {
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        parts.push(&rest[..start]);
        rest = &rest[start + end + 1..];
    }
    parts.push(rest);

    let mut value = value;
    let last = parts.len() - 1;
    for (index, part) in parts.iter().enumerate() {
        if index == 0 {
            let Some(after) = value.strip_prefix(part) else {
                return false;
            };
            value = after;
        } else if index == last {
            return value.len() > part.len() && value.ends_with(part);
        } else {
            let Some(found) = value.find(part).filter(|found| *found > 0) else {
                return false;
            };
            value = &value[found + part.len()..];
        }
    }
    value.is_empty()
}

/// Waits for something done in the background, like writing the expiry of a session
pub async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..100 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what} didn't happen");
}
