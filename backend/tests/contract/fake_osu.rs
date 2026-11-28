//! A small fake osu! serving `contract/osu/` as its README describes, on a random port.
//!
//! TODO: once the osu! client's fake osu! (`tests/fake_osu/mod.rs`, branch of the osu! client) is merged, use its
//! `FakeOsu::with_contract()` and `load_contract("login.json", ...)` here instead.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use tokio::net::TcpListener;

/// An answer: status and body as sent.
#[derive(Clone)]
struct Answer {
    status: u16,
    body: String,
}

struct Inner {
    /// Every file except `login.json`, by request line
    answers: HashMap<String, Answer>,
    /// `login.json` for whoever is logging in now
    login: Mutex<HashMap<String, Answer>>,
    /// What was asked, as `GET /path?query [Bearer token]`
    requests: Mutex<Vec<String>>,
    osu_dir: std::path::PathBuf,
}

#[derive(Clone)]
pub struct FakeOsu {
    pub url: String,
    inner: Arc<Inner>,
}

impl FakeOsu {
    /// Serves every file of `osu_dir` except `login.json`.
    pub async fn start(osu_dir: &Path) -> Self {
        let mut answers = HashMap::new();
        let mut files: Vec<_> = std::fs::read_dir(osu_dir)
            .expect("contract/osu can be read")
            .map(|entry| entry.expect("a file of contract/osu").path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
            .filter(|path| path.file_name().is_some_and(|name| name != "login.json"))
            .collect();
        files.sort();
        for file in files {
            answers.extend(read(&file, &[]));
        }

        let inner = Arc::new(Inner {
            answers,
            login: Mutex::new(HashMap::new()),
            requests: Mutex::new(Vec::new()),
            osu_dir: osu_dir.to_path_buf(),
        });
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free port for the fake osu!");
        let url = format!(
            "http://{}",
            listener.local_addr().expect("the fake osu!'s address")
        );
        let app = Router::new().fallback(answer).with_state(inner.clone());
        tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("the fake osu! keeps running");
        });
        Self { url, inner }
    }

    /// Answers as `login.json` tells for the user `osu_id` on top of the others, or stops doing that with `None`.
    pub fn logging_in(&self, osu_id: Option<&str>) {
        let answers = match osu_id {
            Some(osu_id) => read(
                &self.inner.osu_dir.join("login.json"),
                &[("{osuId}", osu_id)],
            ),
            None => HashMap::new(),
        };
        *self.inner.login.lock().expect("not poisoned") = answers;
    }

    /// What was asked since the last call, for information in the report.
    pub fn take_requests(&self) -> Vec<String> {
        std::mem::take(&mut *self.inner.requests.lock().expect("not poisoned"))
    }
}

/// The answers of one file, with `<now>`, `<today-30>` and the variables filled in.
fn read(file: &Path, variables: &[(&str, &str)]) -> HashMap<String, Answer> {
    let text = std::fs::read_to_string(file).expect("a file of contract/osu can be read");
    let Value::Object(entries) =
        serde_json::from_str(&text).expect("a file of contract/osu is JSON")
    else {
        panic!("{} is not an object", file.display());
    };
    let now = Timestamp::from_second(Timestamp::now().as_second()).expect("now is a time");
    let today_minus_30 = (now - SignedDuration::from_hours(24 * 30)).to_string()[..10].to_string();
    let resolve = |text: &str| {
        let mut resolved = text
            .replace("<now>", &now.to_string())
            .replace("<today-30>", &today_minus_30);
        for (name, value) in variables {
            resolved = resolved.replace(name, value);
        }
        resolved
    };

    entries
        .into_iter()
        .filter(|(line, _)| !line.starts_with('#'))
        .map(|(line, answer)| {
            let status = answer
                .get("status")
                .and_then(Value::as_u64)
                .map_or(200, |status| status as u16);
            let body = match answer.get("body") {
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            (
                decode_brackets(&resolve(&line)),
                Answer {
                    status,
                    body: resolve(&body),
                },
            )
        })
        .collect()
}

fn decode_brackets(line: &str) -> String {
    line.replace("%5B", "[")
        .replace("%5D", "]")
        .replace("%5b", "[")
        .replace("%5d", "]")
}

async fn answer(
    State(inner): State<Arc<Inner>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let target = uri
        .path_and_query()
        .map_or(uri.path(), |target| target.as_str());
    let line = decode_brackets(&format!("{method} {target}"));
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(|value| format!(" [{value}]"))
        .unwrap_or_default();
    inner
        .requests
        .lock()
        .expect("not poisoned")
        .push(format!("{line}{authorization}"));

    let found = inner
        .login
        .lock()
        .expect("not poisoned")
        .get(&line)
        .cloned()
        .or_else(|| inner.answers.get(&line).cloned())
        .or_else(|| many_users(&inner, &line));
    let Answer { status, body } = found.unwrap_or(Answer {
        status: 404,
        body: r#"{"error":null}"#.to_string(),
    });
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [(header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

/// Many users at once, made of those answered on their own. Like osu!, it leaves out whoever it doesn't know.
fn many_users(inner: &Inner, line: &str) -> Option<Answer> {
    let query = line.strip_prefix("GET /api/v2/users?")?;
    let users: Vec<&str> = query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("ids[]="))
        .filter_map(|id| inner.answers.get(&format!("GET /api/v2/users/{id}?key=id")))
        .filter(|answer| answer.status == 200)
        .map(|answer| answer.body.as_str())
        .collect();
    Some(Answer {
        status: 200,
        body: format!(r#"{{"users":[{}]}}"#, users.join(",")),
    })
}
