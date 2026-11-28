//! Going through the recorded steps against the running backend: logging in each role, building each request from its file,
//! sending it and comparing the answer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use bnplanner::routes::developer::DeveloperTools;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use regex::Regex;
use serde_json::Value;
use tokio::sync::OwnedRwLockWriteGuard;

use super::compare::{
    Context, Difference, canonical, compare_json, matches_text, same_content_type, shorten, show,
};
use super::discord::{RecordingDiscord, Sent};
use super::fake_osu::FakeOsu;
use super::files::{Step, contract_dir};

/// The roles that log in before the first step, by the osu! id the seed has them with.
const ROLES: [(&str, &str); 7] = [
    ("VIEWER", "1"),
    ("EDITOR", "2"),
    ("ADMIN", "3"),
    ("DEVELOPER", "2369776"),
    ("PROBATION", "11"),
    ("FORMER", "15"),
    ("RESTRICTED", "16"),
];

/// Another browser of the viewer, logged in right before the logout (the first step that uses it).
const OTHER_BROWSER: (&str, &str) = ("VIEWER-other-browser", "1");

/// Where logging in returns to, from `login.website-url`.
const WEBSITE: &str = "http://localhost:3000";

/// Steps whose body is recorded as text with a JSON content type, but was sent as that text rather than as a JSON string. The
/// recording can't tell `nope` sent as it is from `"nope"` sent as JSON, both are recorded as `"nope"`.
const RAW_JSON_BODIES: &[&str] = &["225-add-not-json"];

/// How long the backend gets to answer one request, well above the long-poll's `planner.wait-millis`.
const TIMEOUT: Duration = Duration::from_secs(30);

static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<(session|csrf):([^>]+)>|<(token|state):(\d+)>").expect("a valid regex")
});
static STATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[?&]state=([^&]+)").expect("a valid regex"));
static LOGIN_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Bearer access-(\d+)").expect("a valid regex"));

/// A browser that logged in: its session cookie and CSRF token. One per role, like a cookie jar.
#[derive(Debug, Clone)]
struct Browser {
    session: String,
    csrf: String,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Passed,
    Failed(Vec<Difference>),
    /// Couldn't be sent, because what it needs isn't there: a login, a token or a state of an earlier step
    Unreachable(String),
}

#[derive(Debug, Clone)]
pub struct StepResult {
    pub id: String,
    pub controller: &'static str,
    /// Like `VIEWER GET /v2/session`
    pub request: String,
    pub outcome: Outcome,
    /// What the Kotlin backend asked osu! and what this one did, for information
    pub osu_recorded: Vec<String>,
    pub osu_actual: Vec<String>,
}

#[derive(Debug, Clone)]
struct Prepared {
    method: reqwest::Method,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

#[derive(Debug)]
struct Answer {
    status: u16,
    content_type: Option<String>,
    location: Option<String>,
    set_cookies: Vec<String>,
    body: Vec<u8>,
}

pub struct Replay {
    client: reqwest::Client,
    planner: String,
    osu: FakeOsu,
    pub context: Context,
    browsers: HashMap<String, Browser>,
    /// Why a browser couldn't log in, by its label
    login_failures: HashMap<String, String>,
    /// The feed token this backend answered, by step
    tokens: HashMap<u32, String>,
    /// The backend's jobs queue, waited for after the admin syncs like the Kotlin test does
    jobs: Arc<bnplanner::service::OsuJobs>,
    /// The backend's developer tools, to hold their work like the Kotlin test does
    developer: DeveloperTools,
    /// The work held until a later step
    held: Option<OwnedRwLockWriteGuard<()>>,
    /// Takes Discord's place in the backend, to compare the messages of each step
    discord: Arc<RecordingDiscord>,
    /// The messages each step should send (`tests/contract/discord-messages.json`), `None` to record them instead
    discord_expected: Option<BTreeMap<String, Vec<Sent>>>,
    /// The messages each step sent
    pub discord_sent: BTreeMap<String, Vec<Sent>>,
}

impl Replay {
    pub fn new(
        planner: &str,
        osu: FakeOsu,
        jobs: Arc<bnplanner::service::OsuJobs>,
        developer: DeveloperTools,
        discord: Arc<RecordingDiscord>,
        discord_expected: Option<BTreeMap<String, Vec<Sent>>>,
    ) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .expect("an HTTP client");
        Self {
            client,
            planner: planner.to_string(),
            context: Context::new(planner, &osu.url),
            osu,
            browsers: HashMap::new(),
            login_failures: HashMap::new(),
            tokens: HashMap::new(),
            jobs,
            developer,
            discord,
            discord_expected,
            discord_sent: BTreeMap::new(),
            held: None,
        }
    }

    /// Logs in every role, as `contract/README.md` describes. A role that can't log in makes its steps unreachable.
    pub async fn log_in_roles(&mut self) {
        for (label, osu_id) in ROLES {
            self.log_in_as(label, osu_id).await;
        }
    }

    /// Why each role couldn't log in.
    pub fn login_failures(&self) -> BTreeMap<String, String> {
        self.login_failures.clone().into_iter().collect()
    }

    async fn log_in_as(&mut self, label: &str, osu_id: &str) {
        match self.log_in(osu_id).await {
            Ok(browser) => {
                self.browsers.insert(label.to_string(), browser);
            }
            Err(reason) => {
                self.login_failures.insert(label.to_string(), reason);
            }
        }
    }

    async fn log_in(&self, osu_id: &str) -> Result<Browser, String> {
        let start = self
            .send(&self.get("/oauth2/authorization/osu?returnTo=/", None))
            .await?;
        let state = start
            .location
            .as_deref()
            .and_then(|location| STATE.captures(location))
            .map(|found| found[1].to_string())
            .ok_or_else(|| {
                format!(
                    "GET /oauth2/authorization/osu answered {} without a state to log in with",
                    start.status
                )
            })?;
        let first = session_of(&start.set_cookies).ok_or_else(|| {
            "GET /oauth2/authorization/osu set no PLANNER_SESSION cookie".to_string()
        })?;

        self.osu.logging_in(Some(osu_id));
        let callback = self
            .send(&self.get(
                &format!("/login/oauth2/code/osu?code=code&state={state}"),
                Some(&first),
            ))
            .await;
        self.osu.logging_in(None);
        let callback = callback?;
        if callback.location.as_deref() != Some(&format!("{WEBSITE}/")) {
            return Err(format!(
                "GET /login/oauth2/code/osu answered {} to {:?}, not to {WEBSITE}/",
                callback.status, callback.location
            ));
        }
        let session = session_of(&callback.set_cookies).unwrap_or(first);

        let answer = self.send(&self.get("/v2/session", Some(&session))).await?;
        let csrf = serde_json::from_slice::<Value>(&answer.body)
            .ok()
            .and_then(|body| body.get("csrfToken")?.as_str().map(str::to_string))
            .ok_or_else(|| {
                format!(
                    "GET /v2/session answered {} without a csrfToken",
                    answer.status
                )
            })?;
        Ok(Browser { session, csrf })
    }

    fn get(&self, target: &str, session: Option<&str>) -> Prepared {
        Prepared {
            method: reqwest::Method::GET,
            url: format!("{}{target}", self.planner),
            headers: session
                .map(|session| vec![("Cookie".to_string(), format!("PLANNER_SESSION={session}"))])
                .unwrap_or_default(),
            body: None,
        }
    }

    /// Replays the steps in order, never stopping at a difference.
    pub async fn run(&mut self, steps: &[Step]) -> Vec<StepResult> {
        let mut results = BTreeMap::new();
        let mut done = HashSet::new();
        for step in steps {
            if done.contains(&step.step) {
                continue;
            }
            match step.answer_after_step {
                None => {
                    results.insert(step.step, self.replay(step).await);
                }
                Some(after) => {
                    // The long-poll: send it, perform the step it waits for meanwhile, then read its answer
                    let Some(other) = steps.iter().find(|other| other.step == after) else {
                        results.insert(
                            step.step,
                            unreachable(step, format!("waits for step {after}, which isn't there")),
                        );
                        continue;
                    };
                    match self.prepare(step).await {
                        Err(reason) => {
                            results.insert(step.step, unreachable(step, reason));
                        }
                        Ok(prepared) => {
                            let client = self.client.clone();
                            let waiting = {
                                let prepared = prepared.clone();
                                tokio::spawn(async move { send_with(&client, &prepared).await })
                            };
                            // It is waiting by then
                            tokio::time::sleep(Duration::from_millis(200)).await;
                            results.insert(other.step, self.replay(other).await);
                            done.insert(other.step);
                            let answer = waiting.await.unwrap_or_else(|error| {
                                Err(format!("the request failed: {error}"))
                            });
                            results
                                .insert(step.step, self.check(step, &prepared, answer, Vec::new()));
                        }
                    }
                }
            }
        }
        results.into_values().collect()
    }

    async fn replay(&mut self, step: &Step) -> StepResult {
        // The Kotlin test holds background work during some steps and waits for it after others (README, "What the Kotlin
        // test does around some steps"): the import of missing beatmaps (import-missing to sync-waiting-while-searching),
        // the developer import (import-start to import-while-running), the ranked history import (history-start to
        // history-stop, and history-modes). The admin syncs are waited for in `replay_held`.
        self.hold_before(step).await;
        let result = self.replay_held(step).await;
        self.release_after(step).await;
        result
    }

    /// The import of missing beatmaps, the developer import and the ranked history import wait while the steps look at them,
    /// as in the Kotlin test
    async fn hold_before(&mut self, step: &Step) {
        if step.name == "import-missing" {
            self.held = Some(self.jobs.hold().await);
            return;
        }
        let tools = &self.developer;
        match step.name.as_str() {
            "import-start" => self.held = Some(tools.transfer.hold().await),
            "history-start" | "history-modes" => self.held = Some(tools.history.hold().await),
            _ => {}
        }
    }

    /// Releases what was held at the end of the last step of its group, and waits until it is done
    async fn release_after(&mut self, step: &Step) {
        if step.name == "sync-waiting-while-searching" {
            self.held = None;
            self.jobs.finish().await;
            return;
        }
        let tools = &self.developer;
        match step.name.as_str() {
            "import-while-running" => {
                self.held = None;
                tools.transfer.finish().await;
            }
            "history-stop" | "history-modes" => {
                self.held = None;
                tools.history.finish().await;
            }
            _ => {}
        }
    }

    async fn replay_held(&mut self, step: &Step) -> StepResult {
        let prepared = match self.prepare(step).await {
            Ok(prepared) => prepared,
            Err(reason) => return unreachable(step, reason),
        };

        self.osu.take_requests();
        self.discord.take();
        // Logging in itself: osu! answers as login.json tells for whoever logged in when recording
        let logging_in = (step.request.path == "/login/oauth2/code/osu")
            .then(|| {
                step.osu_requests
                    .iter()
                    .find_map(|line| LOGIN_TOKEN.captures(line).map(|found| found[1].to_string()))
            })
            .flatten();
        if let Some(osu_id) = &logging_in {
            self.osu.logging_in(Some(osu_id));
        }
        let answer = self.send(&prepared).await;
        if logging_in.is_some() {
            self.osu.logging_in(None);
        }
        // The syncs of users and beatmaps an admin asks for run in the background; the Kotlin test waits for them, so the
        // requests to osu! belong to the step
        // Not while the queue is held, its work belongs to the step that releases it
        if is_admin_sync(step) && self.held.is_none() {
            self.jobs.finish().await;
        }
        let osu_actual = self.osu.take_requests();
        let mut result = self.check(step, &prepared, answer, osu_actual);
        let sent = self.discord.take();
        let differences = match &self.discord_expected {
            Some(expected) => super::discord::compare(
                expected.get(&step.id()).map_or(&[][..], Vec::as_slice),
                &sent,
            ),
            None => Vec::new(),
        };
        self.discord_sent.insert(step.id(), sent);
        if !differences.is_empty() {
            result.outcome = match result.outcome {
                Outcome::Passed => Outcome::Failed(differences),
                Outcome::Failed(mut others) => {
                    others.extend(differences);
                    Outcome::Failed(others)
                }
                unreachable => unreachable,
            };
        }
        result
    }

    /// The request of a step as this backend needs it: with its own cookies, CSRF tokens, feed tokens and states.
    async fn prepare(&mut self, step: &Step) -> Result<Prepared, String> {
        let request = &step.request;
        let mut texts: Vec<&str> = request.headers.values().map(String::as_str).collect();
        texts.extend(request.query.as_deref());
        if texts.iter().any(|text| text.contains(OTHER_BROWSER.0))
            && !self.browsers.contains_key(OTHER_BROWSER.0)
            && !self.login_failures.contains_key(OTHER_BROWSER.0)
        {
            self.log_in_as(OTHER_BROWSER.0, OTHER_BROWSER.1).await;
        }

        let target = match &request.query {
            Some(query) => format!("{}?{}", request.path, self.resolve(query)?),
            None => request.path.clone(),
        };
        let mut headers = Vec::new();
        for (name, value) in &request.headers {
            headers.push((name.clone(), self.resolve(value)?));
        }
        let content_type = request.headers.get("Content-Type").map(String::as_str);
        let body = match &request.body {
            None => None,
            Some(body) => Some(self.body(step, body, content_type)?),
        };
        Ok(Prepared {
            method: reqwest::Method::from_bytes(request.method.as_bytes())
                .map_err(|error| format!("method {}: {error}", request.method))?,
            url: format!("{}{target}", self.planner),
            headers,
            body,
        })
    }

    fn body(
        &self,
        step: &Step,
        body: &Value,
        content_type: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        if let Value::Object(object) = body
            && object.len() == 1
        {
            if let Some(Value::String(file)) = object.get("gzippedFile") {
                let path = contract_dir().join(file);
                let bytes = std::fs::read(&path)
                    .map_err(|error| format!("can't read {}: {error}", path.display()))?;
                return Ok(gzip(&bytes));
            }
            if let Some(Value::String(text)) = object.get("gzippedText") {
                return Ok(gzip(text.as_bytes()));
            }
        }
        let is_json = content_type.is_some_and(|content_type| content_type.contains("json"));
        Ok(match body {
            Value::String(text) if !is_json || RAW_JSON_BODIES.contains(&step.id().as_str()) => {
                text.clone().into_bytes()
            }
            other => other.to_string().into_bytes(),
        })
    }

    /// Puts in what this run has for `<session:…>`, `<csrf:…>`, `<token:NNN>` and `<state:NNN>`.
    fn resolve(&self, text: &str) -> Result<String, String> {
        let mut resolved = String::new();
        let mut last = 0;
        for found in REFERENCE.captures_iter(text) {
            let whole = found.get(0).expect("a match");
            resolved.push_str(&text[last..whole.start()]);
            last = whole.end();
            let value = if let (Some(kind), Some(label)) = (found.get(1), found.get(2)) {
                let label = label.as_str();
                let browser = self.browsers.get(label).ok_or_else(|| {
                    match self.login_failures.get(label) {
                        Some(reason) => format!("{label} can't log in: {reason}"),
                        None => {
                            format!("needs the browser {label}, which an earlier step didn't give")
                        }
                    }
                })?;
                if kind.as_str() == "session" {
                    browser.session.clone()
                } else {
                    browser.csrf.clone()
                }
            } else {
                let kind = &found[3];
                let step: u32 = found[4].parse().expect("a step number");
                let known = if kind == "token" {
                    self.tokens.get(&step)
                } else {
                    self.context.states.get(&step)
                };
                known.cloned().ok_or_else(|| {
                    format!("needs the {kind} of step {step:03}, which it didn't answer")
                })?
            };
            resolved.push_str(&value);
        }
        resolved.push_str(&text[last..]);
        Ok(resolved)
    }

    async fn send(&self, prepared: &Prepared) -> Result<Answer, String> {
        send_with(&self.client, prepared).await
    }

    /// Compares the answer with the recorded one, and keeps what later steps need of it.
    fn check(
        &mut self,
        step: &Step,
        prepared: &Prepared,
        answer: Result<Answer, String>,
        osu_actual: Vec<String>,
    ) -> StepResult {
        let mut result = StepResult {
            id: step.id(),
            controller: step.controller(),
            request: describe(step),
            outcome: Outcome::Passed,
            osu_recorded: step.osu_requests.clone(),
            osu_actual,
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                result.outcome =
                    Outcome::Failed(vec![Difference::new("answer", "an answer", error)]);
                return result;
            }
        };
        let recorded = &step.response;
        let mut differences = Vec::new();

        if answer.status != recorded.status {
            differences.push(Difference::new(
                "status",
                recorded.status.to_string(),
                answer.status.to_string(),
            ));
        }
        if !same_content_type(
            recorded.content_type.as_deref(),
            answer.content_type.as_deref(),
        ) {
            differences.push(Difference::new(
                "Content-Type",
                format!("{:?}", recorded.content_type),
                format!("{:?}", answer.content_type),
            ));
        }

        let gzipped = recorded.body_encoding.as_deref() == Some("gzip");
        let body = if gzipped && !answer.body.is_empty() {
            let mut unzipped = Vec::new();
            match GzDecoder::new(answer.body.as_slice()).read_to_end(&mut unzipped) {
                Ok(_) => unzipped,
                Err(error) => {
                    differences.push(Difference::new(
                        "(body)",
                        "gzipped",
                        format!("not gzip: {error}"),
                    ));
                    Vec::new()
                }
            }
        } else {
            answer.body.clone()
        };
        let text = String::from_utf8_lossy(&body).to_string();
        let mut actual_json = None;
        if recorded.body == Value::String(String::new()) {
            if !body.is_empty() {
                differences.push(Difference::new("(body)", "empty", shorten(&text)));
            }
        } else if gzipped
            || recorded
                .content_type
                .as_deref()
                .is_some_and(|content_type| content_type.contains("json"))
        {
            match serde_json::from_slice::<Value>(&body) {
                Ok(mut json) => {
                    canonical(&step.request.path, &mut json);
                    differences.extend(compare_json(&recorded.body, &json, &self.context));
                    actual_json = Some(json);
                }
                Err(_) => differences.push(Difference::new(
                    "(body)",
                    show(Some(&recorded.body)),
                    format!("not JSON: {}", shorten(&text)),
                )),
            }
        } else {
            let same = match &recorded.body {
                Value::String(recorded) => matches_text(recorded, &text, &self.context),
                _ => false,
            };
            if !same {
                differences.push(Difference::new(
                    "(body)",
                    show(Some(&recorded.body)),
                    shorten(&text),
                ));
            }
        }

        self.keep(step, prepared, &answer, actual_json.as_ref());
        if !differences.is_empty() {
            result.outcome = Outcome::Failed(differences);
        }
        result
    }

    /// The feed token, the OAuth state and the browser of this step, for the requests of later steps.
    fn keep(&mut self, step: &Step, prepared: &Prepared, answer: &Answer, json: Option<&Value>) {
        if let Some(token) = json
            .and_then(|json| json.get("token"))
            .and_then(Value::as_str)
        {
            self.tokens.insert(step.step, token.to_string());
        }
        if let Some(state) = answer
            .location
            .as_deref()
            .and_then(|location| STATE.captures(location))
        {
            self.context.states.insert(step.step, state[1].to_string());
        }
        // `<session:browser-of-step-NNN>`: the session this step set, else the one it sent
        let sent = prepared
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("Cookie"))
            .and_then(|(_, cookie)| cookie.strip_prefix("PLANNER_SESSION="))
            .map(str::to_string);
        if let Some(session) = session_of(&answer.set_cookies).or(sent) {
            self.browsers.insert(
                format!("browser-of-step-{:03}", step.step),
                Browser {
                    session,
                    csrf: String::new(),
                },
            );
        }
    }
}

async fn send_with(client: &reqwest::Client, prepared: &Prepared) -> Result<Answer, String> {
    let mut request = client.request(prepared.method.clone(), &prepared.url);
    for (name, value) in &prepared.headers {
        request = request.header(name, value);
    }
    if let Some(body) = &prepared.body {
        request = request.body(body.clone());
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("{} {}: {error}", prepared.method, prepared.url))?;
    let header = |name: reqwest::header::HeaderName| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let status = response.status().as_u16();
    let content_type = header(reqwest::header::CONTENT_TYPE);
    let location = header(reqwest::header::LOCATION);
    let set_cookies = response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect();
    let body = response
        .bytes()
        .await
        .map_err(|error| format!("reading the answer: {error}"))?
        .to_vec();
    Ok(Answer {
        status,
        content_type,
        location,
        set_cookies,
        body,
    })
}

/// The value of the `PLANNER_SESSION` cookie set, unless it is emptied.
fn session_of(set_cookies: &[String]) -> Option<String> {
    set_cookies.iter().find_map(|cookie| {
        let value = cookie.strip_prefix("PLANNER_SESSION=")?.split(';').next()?;
        (!value.is_empty()).then(|| value.to_string())
    })
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).expect("gzips in memory");
    encoder.finish().expect("gzips in memory")
}

fn describe(step: &Step) -> String {
    let query = step
        .request
        .query
        .as_deref()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    format!(
        "{} {} {}{query}",
        step.role, step.request.method, step.request.path
    )
}

fn unreachable(step: &Step, reason: String) -> StepResult {
    StepResult {
        id: step.id(),
        controller: step.controller(),
        request: describe(step),
        outcome: Outcome::Unreachable(reason),
        osu_recorded: step.osu_requests.clone(),
        osu_actual: Vec::new(),
    }
}

/// A sync of users or beatmaps an admin asked for, which runs in the background, or asking how many wait (after which the
/// Kotlin test waits for the import of missing beatmaps). Not the start of that import itself, which is held until
/// `sync-waiting-while-searching`, see `Replay::hold_before`.
fn is_admin_sync(step: &Step) -> bool {
    step.request.path.starts_with("/v2/admin/sync/")
        && step.request.path != "/v2/admin/sync/beatmaps/missing"
}
