//! Calls to Discord's REST API with the bot token, waiting as Discord's rate limit headers ask.
//!
//! Discord answers each call with how many are left in its bucket (`X-RateLimit-Remaining`) and when it fills again
//! (`X-RateLimit-Reset-After`). When none are left, the next call on that route waits. A 429 says how long to wait
//! (`retry_after`), for the route or, when `global`, for every call of the bot; the call is then tried again.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderMap, USER_AGENT};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::time::Instant;

/// Discord's API, version 10.
pub const DISCORD_API: &str = "https://discord.com/api/v10";

/// How often a call is tried when Discord keeps answering 429.
const MAX_ATTEMPTS: u32 = 5;

/// The longest a call waits for the rate limit before giving up, so a broken header can't stop the queue for hours.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// Discord's error codes the planner acts on.
pub mod codes {
    /// The channel was deleted
    pub const UNKNOWN_CHANNEL: u64 = 10003;
    /// The bot can't see the channel, or was removed from the server
    pub const MISSING_ACCESS: u64 = 50001;
}

/// Calls Discord with the bot token. Cheap to share: clone the `Arc`.
pub struct DiscordApi {
    http: reqwest::Client,
    base_url: String,
    token: String,
    limits: Mutex<Limits>,
}

#[derive(Default)]
struct Limits {
    /// Every call waits until then, after a global 429
    global_until: Option<Instant>,
    /// Calls of a route wait until then
    routes: HashMap<String, Instant>,
}

#[derive(Debug)]
pub enum DiscordError {
    /// Discord answered with an error, with its error code when it gave one
    Status {
        status: StatusCode,
        code: Option<u64>,
        message: String,
    },
    /// Discord couldn't be reached, or its answer couldn't be read
    Http(reqwest::Error),
    /// Still rate limited after trying a few times
    RateLimited,
}

impl DiscordError {
    pub fn code(&self) -> Option<u64> {
        match self {
            DiscordError::Status { code, .. } => *code,
            _ => None,
        }
    }
}

impl fmt::Display for DiscordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiscordError::Status {
                status,
                code: Some(code),
                message,
            } => write!(f, "Discord answered {status}: {message} (code {code})"),
            DiscordError::Status {
                status, message, ..
            } => write!(f, "Discord answered {status}: {message}"),
            DiscordError::Http(error) => write!(f, "Can't reach Discord: {error}"),
            DiscordError::RateLimited => f.write_str("Discord kept answering 429, gave up"),
        }
    }
}

impl std::error::Error for DiscordError {}

impl From<reqwest::Error> for DiscordError {
    fn from(error: reqwest::Error) -> Self {
        DiscordError::Http(error)
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    code: Option<u64>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct RateLimitedBody {
    #[serde(default)]
    retry_after: Option<f64>,
    #[serde(default)]
    global: bool,
}

impl DiscordApi {
    /// Calls Discord itself.
    pub fn new(token: &str) -> Arc<Self> {
        Self::with_base_url(token, DISCORD_API)
    }

    /// Calls another address instead of Discord, for tests.
    pub fn with_base_url(token: &str, base_url: &str) -> Arc<Self> {
        // reqwest is built without a crypto provider of its own, so it takes ring like mongodb. Fails only when one is
        // installed already, which is just as good.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("the HTTP client builds");
        Arc::new(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            token: token.to_string(),
            limits: Mutex::new(Limits::default()),
        })
    }

    /// Calls `path` (after `/api/v10`) and reads the answer as `T`. The method and path are taken as the rate limit bucket,
    /// which is what Discord's buckets come down to for the few calls the planner makes; a 429 covers the rest.
    pub async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T, DiscordError> {
        Ok(self.send(method, path, body).await?.json().await?)
    }

    /// Calls `path` and leaves out the answer.
    pub async fn call_ignoring_answer(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(), DiscordError> {
        self.send(method, path, body).await.map(|_| ())
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<reqwest::Response, DiscordError> {
        let route = format!("{method} {path}");
        for _ in 0..MAX_ATTEMPTS {
            self.wait_for(&route).await;

            let mut request = self
                .http
                .request(method.clone(), format!("{}{path}", self.base_url))
                .header(AUTHORIZATION, format!("Bot {}", self.token))
                .header(
                    USER_AGENT,
                    "DiscordBot (https://github.com/Greaper/nomination-planner, 1.0)",
                );
            if let Some(body) = body {
                request = request.json(body);
            }
            let response = request.send().await?;
            let status = response.status();
            self.remember_bucket(&route, response.headers());

            if status == StatusCode::TOO_MANY_REQUESTS {
                let headers = response.headers().clone();
                let body: Option<RateLimitedBody> = response.json().await.ok();
                let retry_after = body
                    .as_ref()
                    .and_then(|body| body.retry_after)
                    .or_else(|| header_seconds(&headers, "retry-after"))
                    .unwrap_or(1.0);
                let global = body.as_ref().is_some_and(|body| body.global)
                    || headers
                        .get("x-ratelimit-scope")
                        .is_some_and(|scope| scope == "global");
                tracing::warn!(
                    "Discord rate limited {route}, trying again in {retry_after} s (global = {global})"
                );
                self.block(&route, global, seconds(retry_after));
                continue;
            }

            if !status.is_success() {
                let text = response.text().await.unwrap_or_default();
                let error: Option<ErrorBody> = serde_json::from_str(&text).ok();
                return Err(DiscordError::Status {
                    status,
                    code: error.as_ref().and_then(|error| error.code),
                    message: error.and_then(|error| error.message).unwrap_or(text),
                });
            }
            return Ok(response);
        }
        Err(DiscordError::RateLimited)
    }

    async fn wait_for(&self, route: &str) {
        let until = {
            let limits = self.limits.lock().expect("not poisoned");
            [limits.global_until, limits.routes.get(route).copied()]
                .into_iter()
                .flatten()
                .max()
        };
        if let Some(until) = until {
            let wait = until
                .saturating_duration_since(Instant::now())
                .min(MAX_WAIT);
            if !wait.is_zero() {
                tracing::debug!("Waiting {wait:?} for Discord's rate limit of {route}");
                tokio::time::sleep(wait).await;
            }
        }
    }

    /// When a bucket is empty, the next call of the route waits until it fills again.
    fn remember_bucket(&self, route: &str, headers: &HeaderMap) {
        let remaining = headers
            .get("x-ratelimit-remaining")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        let mut limits = self.limits.lock().expect("not poisoned");
        match (
            remaining,
            header_seconds(headers, "x-ratelimit-reset-after"),
        ) {
            (Some(0), Some(reset_after)) => {
                limits
                    .routes
                    .insert(route.to_string(), Instant::now() + seconds(reset_after));
            }
            _ => {
                limits.routes.remove(route);
            }
        }
    }

    fn block(&self, route: &str, global: bool, wait: Duration) {
        let until = Instant::now() + wait;
        let mut limits = self.limits.lock().expect("not poisoned");
        if global {
            limits.global_until = Some(until);
        } else {
            limits.routes.insert(route.to_string(), until);
        }
    }
}

fn header_seconds(headers: &HeaderMap, name: &str) -> Option<f64> {
    headers
        .get(name)?
        .to_str()
        .ok()?
        .parse::<f64>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
}

fn seconds(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds.clamp(0.0, MAX_WAIT.as_secs_f64()))
}
