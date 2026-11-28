//! A local server pretending to be osu!, which records every request it gets. Each test file that uses it starts with
//! `mod fake_osu;`.
//!
//! Answers are set up by request line, the method, a space, and the path with its query (`GET /api/v2/users/5?key=id`).
//! Brackets match whether they are sent percent-encoded or not, as `contract/README.md` describes. Anything not set up is
//! answered `404` with `{"error":null}`. Every answer has `Content-Type: application/json`, also the HTML pages, like the
//! fake osu! of the Kotlin tests.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Response, StatusCode, Uri};
use bnplanner::osu::{OsuClient, OsuSettings};
use jiff::tz::Offset;
use jiff::{Timestamp, ToSpan};
use tokio::net::TcpListener;

/// A request osu! got
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// The path and query, exactly as sent
    pub uri: String,
    /// By lowercase name
    pub headers: HashMap<String, Vec<String>>,
    pub body: String,
}

impl Request {
    /// Every value of a header joined by commas, `None` without one
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(|it| it.join(","))
    }

    /// The request line as answers are set up by
    pub fn line(&self) -> String {
        format!("{} {}", self.method, self.uri)
    }
}

#[derive(Debug, Clone)]
struct Answer {
    status: u16,
    body: String,
    headers: Vec<(String, String)>,
    delay: Duration,
}

#[derive(Default)]
struct State {
    answers: HashMap<String, Answer>,
    /// Answered once each, before the usual answer
    first_answers: HashMap<String, VecDeque<Answer>>,
    requests: Vec<Request>,
}

pub struct FakeOsu {
    pub url: String,
    state: Arc<Mutex<State>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for FakeOsu {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// `%5B` and `%5D` as brackets, so a request matches however it sends them
fn normalize(line: &str) -> String {
    line.replace("%5B", "[")
        .replace("%5b", "[")
        .replace("%5D", "]")
        .replace("%5d", "]")
}

impl FakeOsu {
    /// Without any answers
    pub async fn start() -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("binds a random port");
        let url = format!("http://{}", listener.local_addr().expect("has an address"));

        let handler_state = state.clone();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let state = handler_state.clone();
                async move { handle(&state, method, uri, headers, body).await }
            },
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("the fake osu! keeps running");
        });

        Self { url, state, server }
    }

    /// With the answers of `contract/osu/`, without those only given during a login (`login.json`)
    pub async fn with_contract() -> Self {
        let osu = Self::start().await;
        for name in [
            "beatmapsets.json",
            "events.json",
            "groups.json",
            "token.json",
            "users.json",
        ] {
            osu.load_contract(name, &[]);
        }
        osu
    }

    /// The `contract/` folder of the repository
    pub fn contract_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../contract")
    }

    /// The answers of one file of `contract/osu/`, with `<now>` and `<today-30>` filled in and any other text replaced as
    /// given (like `("{osuId}", "2")` for `login.json`)
    pub fn load_contract(&self, name: &str, replacements: &[(&str, &str)]) {
        let path = Self::contract_dir().join("osu").join(name);
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|ex| panic!("reads {}: {ex}", path.display()));
        for (request, status, body) in contract_answers(&text, replacements) {
            self.respond(&request, status, body);
        }
    }

    /// The usual answer to a request line
    pub fn respond(&self, request: &str, status: u16, body: impl Into<String>) {
        self.set(
            request,
            Answer {
                status,
                body: body.into(),
                headers: Vec::new(),
                delay: Duration::ZERO,
            },
        );
    }

    /// Answers only after waiting this long, for timeouts
    pub fn respond_slowly(&self, request: &str, delay: Duration, body: impl Into<String>) {
        self.set(
            request,
            Answer {
                status: 200,
                body: body.into(),
                headers: Vec::new(),
                delay,
            },
        );
    }

    /// No usual answer to a request line anymore
    pub fn forget(&self, request: &str) {
        self.lock().answers.remove(&normalize(request));
    }

    fn set(&self, request: &str, answer: Answer) {
        self.lock().answers.insert(normalize(request), answer);
    }

    /// Answers "too many requests" the given number of times first, with the `Retry-After` header when given
    pub fn refuse(&self, request: &str, times: usize, retry_after: Option<&str>) {
        let answer = Answer {
            status: 429,
            body: r#"{"error":"too many requests"}"#.to_owned(),
            headers: retry_after
                .map(|it| vec![("Retry-After".to_owned(), it.to_owned())])
                .unwrap_or_default(),
            delay: Duration::ZERO,
        };
        self.lock()
            .first_answers
            .entry(normalize(request))
            .or_default()
            .extend(std::iter::repeat_n(answer, times));
    }

    /// Forgets every answer and request
    pub fn reset(&self) {
        let mut state = self.lock();
        state.answers.clear();
        state.first_answers.clear();
        state.requests.clear();
    }

    pub fn requests(&self) -> Vec<Request> {
        self.lock().requests.clone()
    }

    pub fn clear_requests(&self) {
        self.lock().requests.clear();
    }

    /// The request lines so far, exactly as sent
    pub fn calls(&self) -> Vec<String> {
        self.lock().requests.iter().map(Request::line).collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("the fake osu! isn't poisoned")
    }

    /// Settings of a client that talks to this fake osu!, without time between calls
    pub fn settings(&self) -> OsuSettings {
        OsuSettings {
            base_url: self.url.clone(),
            client_id: "14229".to_owned(),
            client_secret: "made-up-secret".to_owned(),
            min_request_interval: Duration::ZERO,
            timeout: OsuSettings::TIMEOUT,
        }
    }

    /// A client that talks to this fake osu!, without time between calls
    pub fn client(&self) -> OsuClient {
        OsuClient::new(self.settings())
    }

    pub fn user(&self, id: u32, username: &str, groups: &str) {
        self.respond(
            &format!("GET /api/v2/users/{id}?key=id"),
            200,
            format!(r#"{{"id":{id},"username":"{username}","groups":{groups},"is_bot":false}}"#),
        );
    }

    pub fn token_body(access_token: &str, refresh_token: &str, expires_in: i64) -> String {
        format!(
            r#"{{"token_type":"Bearer","expires_in":{expires_in},"access_token":"{access_token}","refresh_token":"{refresh_token}"}}"#
        )
    }

    pub fn token(&self, access_token: &str, expires_in: i64) {
        self.respond(
            "POST /oauth/token",
            200,
            Self::token_body(access_token, "refresh", expires_in),
        );
    }

    /// A beatmap set like the Kotlin `FakeOsu.beatmap`, by Mapper (user 10) with one Hard difficulty
    pub fn beatmap(
        &self,
        id: u32,
        ranked: i32,
        ranked_date: Option<&str>,
        nominations: &str,
        summary: &str,
    ) {
        let ranked_date = ranked_date
            .map(|it| format!("\"{it}\""))
            .unwrap_or_else(|| "null".to_owned());
        self.respond(
            &format!("GET /api/v2/beatmapsets/{id}"),
            200,
            format!(
                r#"{{"id":{id},"artist":"Artist {id}","title":"Title {id}","creator":"Mapper","user_id":10,"ranked":{ranked},
"ranked_date":{ranked_date},"last_updated":"2024-05-06T07:08:09Z","play_count":5,
"current_nominations":{nominations},"nominations_summary":{summary},
"beatmaps":[{{"total_length":100,"user_id":10,"mode":"osu","version":"Hard","bpm":180.5}}]}}"#
            ),
        );
    }

    pub const EVENT_TYPES: &str = "types%5B%5D=nominate&types%5B%5D=qualify&types%5B%5D=rank&types%5B%5D=nomination_reset\
&types%5B%5D=nomination_reset_received&types%5B%5D=disqualify";

    pub fn beatmapset_events(&self, page: u32, status: u16, body: impl Into<String>) {
        self.respond(
            &format!(
                "GET /api/v2/beatmapsets/events?{}&page={page}",
                Self::EVENT_TYPES
            ),
            status,
            body,
        );
    }

    pub fn group_history(
        &self,
        group_id: u32,
        cursor: Option<&str>,
        status: u16,
        body: impl Into<String>,
    ) {
        let after = cursor
            .map(|it| format!("&cursor_string={it}"))
            .unwrap_or_default();
        self.respond(
            &format!("GET /groups/history?group_id={group_id}{after}"),
            status,
            body,
        );
    }

    /// A recorded answer of osu!, from `tests/fake_osu/samples/`
    pub fn sample(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fake_osu/samples")
            .join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|ex| panic!("reads {}: {ex}", path.display()))
    }
}

/// The answers of a file of `contract/osu/` as request line, status and body: a body that is a string as it is, any other as
/// JSON. Keys starting with `#` are comments.
pub fn contract_answers(text: &str, replacements: &[(&str, &str)]) -> Vec<(String, u16, String)> {
    let now = Timestamp::now()
        .round(jiff::Unit::Second)
        .expect("rounds to seconds");
    let today = Offset::UTC.to_datetime(now).date();
    let today_30 = today
        .checked_sub(30.days())
        .expect("30 days before today exists");

    let mut text = text
        .replace("<now>", &now.to_string())
        .replace("<today-30>", &today_30.to_string());
    for (from, to) in replacements {
        text = text.replace(from, to);
    }

    let answers: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&text).expect("a file of contract/osu/ is a JSON object");
    answers
        .into_iter()
        .filter(|(request, _)| !request.starts_with('#'))
        .map(|(request, answer)| {
            let status = answer["status"].as_u64().expect("an answer has a status") as u16;
            let body = match &answer["body"] {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            (request, status, body)
        })
        .collect()
}

async fn handle(
    state: &Mutex<State>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for (name, value) in &headers {
        by_name
            .entry(name.as_str().to_ascii_lowercase())
            .or_default()
            .push(String::from_utf8_lossy(value.as_bytes()).into_owned());
    }
    let request = Request {
        method: method.to_string(),
        uri: uri
            .path_and_query()
            .map(|it| it.as_str().to_owned())
            .unwrap_or_default(),
        headers: by_name,
        body: String::from_utf8_lossy(&body).into_owned(),
    };
    let key = normalize(&request.line());

    let answer = {
        let mut state = state.lock().expect("the fake osu! isn't poisoned");
        state.requests.push(request);
        let first = state
            .first_answers
            .get_mut(&key)
            .and_then(VecDeque::pop_front);
        first
            .or_else(|| state.answers.get(&key).cloned())
            .or_else(|| many_users(&state.answers, &key))
            .unwrap_or(Answer {
                status: 404,
                body: r#"{"error":null}"#.to_owned(),
                headers: Vec::new(),
                delay: Duration::ZERO,
            })
    };

    if !answer.delay.is_zero() {
        tokio::time::sleep(answer.delay).await;
    }

    let mut response = Response::builder()
        .status(StatusCode::from_u16(answer.status).expect("a valid status"))
        .header("Content-Type", "application/json");
    for (name, value) in &answer.headers {
        response = response.header(name, value);
    }
    response
        .body(Body::from(answer.body))
        .expect("a valid answer")
}

/// Many users at once, made of those set up on their own. Like osu!, it leaves out whoever it doesn't know.
fn many_users(answers: &HashMap<String, Answer>, key: &str) -> Option<Answer> {
    let query = key.strip_prefix("GET /api/v2/users?")?;
    let found: Vec<&str> = query
        .split('&')
        .filter_map(|it| it.strip_prefix("ids[]="))
        .filter_map(|id| answers.get(&format!("GET /api/v2/users/{id}?key=id")))
        .filter(|it| it.status == 200)
        .map(|it| it.body.as_str())
        .collect();

    Some(Answer {
        status: 200,
        body: format!(r#"{{"users":[{}]}}"#, found.join(",")),
        headers: Vec::new(),
        delay: Duration::ZERO,
    })
}
