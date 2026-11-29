use std::sync::{Arc, Once};
use std::time::Duration;

use jiff::civil::Date;
use reqwest::RequestBuilder;
use reqwest::header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::clock::{Clock, SystemClock};
use super::error::{Failure, OsuError};
use super::model::{
    AuthToken, BeatmapSet, BeatmapSetSearch, BeatmapsetEventType, BeatmapsetEvents, GroupHistory,
    Me,
};
use super::rate_limit::{OsuWait, RateLimit};
use crate::config;

/// The most events osu! gives at once
pub const EVENTS_PER_PAGE: u32 = 50;

/// The most users osu! gives at once
pub const USERS_PER_CALL: usize = 50;

const GROUP_USERS_START: &str = r#"<script id="json-users" type="application/json">"#;
const GROUP_USERS_END: &str = "</script>";

/// Where osu! is and how the planner talks to it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsuSettings {
    pub base_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// At least this long between two calls to osu!
    pub min_request_interval: Duration,
    /// For connecting, and for each read of an answer. A call that never ends would hold up everything waiting for osu!
    pub timeout: Duration,
}

impl OsuSettings {
    pub const OSU: &str = "https://osu.ppy.sh";
    pub const TIMEOUT: Duration = Duration::from_secs(10);

    /// Where `osu.base-url` says osu! is, without a slash at the end
    pub fn from_config(osu: &config::Osu) -> Self {
        Self {
            base_url: osu.base_url.trim_end_matches('/').to_owned(),
            client_id: osu.client_id.clone(),
            client_secret: osu.client_secret.clone(),
            min_request_interval: Duration::from_millis(osu.min_request_interval_millis),
            timeout: Self::TIMEOUT,
        }
    }
}

/// Every call the planner makes to osu!, one at a time through the rate limit
pub struct OsuClient {
    settings: OsuSettings,
    http: reqwest::Client,
    rate_limit: RateLimit,
}

impl OsuClient {
    pub fn new(settings: OsuSettings) -> Self {
        Self::with_clock(settings, Arc::new(SystemClock))
    }

    pub fn with_clock(settings: OsuSettings, clock: Arc<dyn Clock>) -> Self {
        install_crypto_provider();
        let http = reqwest::Client::builder()
            .connect_timeout(settings.timeout)
            .read_timeout(settings.timeout)
            .build()
            .expect("the HTTP client can be built");

        Self {
            rate_limit: RateLimit::new(settings.min_request_interval, clock),
            settings,
            http,
        }
    }

    pub fn settings(&self) -> &OsuSettings {
        &self.settings
    }

    /// Sends a request when it is its turn, and gives the body of a 2xx answer
    async fn send(
        &self,
        name: &str,
        max_wait: Option<Duration>,
        request: impl Fn() -> RequestBuilder,
    ) -> Result<String, Failure> {
        self.rate_limit
            .call(name, max_wait, || {
                // Built anew for every attempt, and never shared between calls, as they would use the token of each other
                let request = request();
                async move {
                    tracing::debug!("{name} ==>");
                    let response = request
                        .send()
                        .await
                        .map_err(|ex| Failure::Transport(describe(&ex)))?;
                    let status = response.status();
                    if !status.is_success() {
                        let retry_after = response
                            .headers()
                            .get(RETRY_AFTER)
                            .and_then(|it| it.to_str().ok())
                            .map(str::to_owned);
                        return Err(Failure::Status {
                            status: status.as_u16(),
                            retry_after,
                        });
                    }
                    response
                        .text()
                        .await
                        .map_err(|ex| Failure::Transport(describe(&ex)))
                }
            })
            .await
    }

    /// A token of the planner itself, without any user, which can only read what is public
    pub async fn find_client_token(&self) -> Option<AuthToken> {
        let Ok(client_id) = self.settings.client_id.trim().parse::<u64>() else {
            tracing::error!(
                "Could not get a token of the planner itself, osu.client-id is not a number"
            );
            return None;
        };
        let body = serde_json::json!({
            "client_id": client_id,
            "client_secret": self.settings.client_secret,
            "grant_type": "client_credentials",
            "scope": "public",
        })
        .to_string();
        let uri = format!("{}/oauth/token", self.settings.base_url);

        let result = self
            .send("a token", None, || {
                self.http
                    .post(&uri)
                    .header(CONTENT_TYPE, "application/json")
                    .header(ACCEPT, "application/json")
                    .body(body.clone())
            })
            .await
            .and_then(|body| parse::<AuthToken>(&body));

        match result {
            Ok(token) => Some(token),
            Err(failure) => {
                tracing::error!("Could not get a token of the planner itself: {failure}");
                None
            }
        }
    }

    /// Asks the api of osu! something on behalf of whoever the token belongs to. `path` starts after `/api/v2` and is sent
    /// as it is, so brackets are written as `%5B` and `%5D` the way the Kotlin backend sent them.
    pub async fn get(&self, path: &str, token: &str, wait: OsuWait) -> Result<String, Failure> {
        let uri = format!("{}/api/v2{path}", self.settings.base_url);
        self.send(&format!("GET {uri}"), wait.max_wait(), || {
            self.http.get(&uri).bearer_auth(token)
        })
        .await
    }

    /// Finds a beatmap set, `None` when osu! doesn't know it.
    ///
    /// Fails with [`OsuError::LoginExpired`] when osu! no longer accepts the token, and [`OsuError::Unavailable`] when osu!
    /// gave no clear answer.
    pub async fn find_beatmap_with_id(
        &self,
        token: &str,
        osu_id: u32,
        wait: OsuWait,
    ) -> Result<Option<BeatmapSet>, OsuError> {
        let result = self
            .get(&format!("/beatmapsets/{osu_id}"), token, wait)
            .await
            .and_then(|body| parse::<BeatmapSet>(&body));

        match result {
            Ok(beatmap_set) => Ok(Some(beatmap_set)),
            Err(failure) if failure.status() == Some(404) => {
                tracing::info!("Beatmap is unknown to the osu api, using id {osu_id}");
                Ok(None)
            }
            Err(failure) if failure.status() == Some(401) => Err(OsuError::LoginExpired),
            Err(failure) => Err(OsuError::unavailable(
                format!("Unable to get a beatmap from the osu api, using id {osu_id}"),
                failure,
            )),
        }
    }

    /// Finds a user, `None` when osu! doesn't know them (which is also the case for restricted users).
    ///
    /// Fails with [`OsuError::Unavailable`] when osu! gave no clear answer, also when it refuses the token.
    pub async fn find_user_with_id(
        &self,
        token: &str,
        osu_id: u32,
        wait: OsuWait,
    ) -> Result<Option<Me>, OsuError> {
        let result = self
            .get(&format!("/users/{osu_id}?key=id"), token, wait)
            .await
            .and_then(|body| parse::<Me>(&body));

        match result {
            Ok(me) => Ok(Some(me)),
            Err(failure) if failure.status() == Some(404) => {
                tracing::info!("User is unknown to the osu api, using id {osu_id}");
                Ok(None)
            }
            Err(failure) => Err(OsuError::unavailable(
                format!("Unable to get a user from the osu api, using id {osu_id}"),
                failure,
            )),
        }
    }

    /// A page of the events of all beatmap sets, newest first, as shown on <https://osu.ppy.sh/beatmapsets/events>.
    /// `page` starts at 1.
    pub async fn find_beatmapset_events(
        &self,
        token: &str,
        page: u32,
    ) -> Result<BeatmapsetEvents, OsuError> {
        let types = BeatmapsetEventType::ALL
            .iter()
            .map(|it| format!("types%5B%5D={}", it.osu_name()))
            .collect::<Vec<_>>()
            .join("&");
        self.get_json(
            &format!("/beatmapsets/events?{types}&page={page}"),
            token,
            "Unable to get the beatmap set events from the osu api",
        )
        .await
    }

    /// A page of all ranked and approved beatmap sets, the oldest ranked first. Without the nominations, only asking for the
    /// beatmap set itself gives those. osu! stops after 10,000 results of one search, so a new search starts at a later day.
    ///
    /// `since` is the first day (in UTC) they were ranked on, `None` for the oldest; `cursor` that of the page before, `None`
    /// for the first page.
    pub async fn search_ranked_beatmapsets(
        &self,
        token: &str,
        since: Option<Date>,
        cursor: Option<&str>,
    ) -> Result<BeatmapSetSearch, OsuError> {
        let query = since
            .map(|it| format!("&q={}", form_encode(&format!("ranked>={it}"))))
            .unwrap_or_default();
        let after = cursor
            .map(|it| format!("&cursor_string={}", form_encode(it)))
            .unwrap_or_default();
        // Built by hand, the cursor must reach osu! exactly as it gave it
        let uri = format!(
            "{}/api/v2/beatmapsets/search?s=ranked&sort=ranked_asc&nsfw=true{query}{after}",
            self.settings.base_url
        );

        self.send(&format!("GET {uri}"), None, || {
            self.http
                .get(&uri)
                .bearer_auth(token)
                .header(ACCEPT, "application/json")
        })
        .await
        .and_then(|body| parse(&body))
        .map_err(|failure| {
            OsuError::unavailable("Unable to search the ranked beatmap sets on osu!", failure)
        })
    }

    /// A page of the nominations of all beatmap sets since the start of a day (in UTC), newest first. osu! may still answer
    /// with older ones. `page` starts at 1.
    pub async fn find_nominations(
        &self,
        token: &str,
        since: Date,
        page: u32,
    ) -> Result<BeatmapsetEvents, OsuError> {
        let kind = BeatmapsetEventType::Nominate.osu_name();
        self.get_json(
            &format!("/beatmapsets/events?types%5B%5D={kind}&min_date={since}&limit={EVENTS_PER_PAGE}&page={page}"),
            token,
            "Unable to get the nominations from the osu api",
        )
        .await
    }

    /// A page of the events of one type of all beatmap sets between two days (in UTC, `until` included), in no useful order.
    /// One type at a time, as osu! takes more than 10 seconds to answer when asked for several types between two days.
    /// `page` starts at 1, fewer than [`EVENTS_PER_PAGE`] events means it is the last page.
    pub async fn find_nomination_history(
        &self,
        token: &str,
        from: Date,
        until: Date,
        kind: BeatmapsetEventType,
        page: u32,
    ) -> Result<BeatmapsetEvents, OsuError> {
        let kind = kind.osu_name();
        self.get_json(
            &format!(
                "/beatmapsets/events?types%5B%5D={kind}&min_date={from}&max_date={until}&limit={EVENTS_PER_PAGE}&page={page}"
            ),
            token,
            "Unable to get the beatmap set events from the osu api",
        )
        .await
    }

    /// A page of the nominations, resets and disqualifications of one beatmap set, newest first. `page` starts at 1, fewer
    /// than [`EVENTS_PER_PAGE`] events means it is the last page.
    pub async fn find_nomination_events_of(
        &self,
        token: &str,
        beatmapset_id: u32,
        page: u32,
    ) -> Result<BeatmapsetEvents, OsuError> {
        let types = [
            BeatmapsetEventType::Nominate,
            BeatmapsetEventType::NominationReset,
            BeatmapsetEventType::Disqualify,
        ]
        .iter()
        .map(|it| format!("types%5B%5D={}", it.osu_name()))
        .collect::<Vec<_>>()
        .join("&");
        self.get_json(
            &format!(
                "/beatmapsets/events?beatmapset_id={beatmapset_id}&{types}&limit={EVENTS_PER_PAGE}&page={page}"
            ),
            token,
            "Unable to get the nominations of a beatmap set from the osu api",
        )
        .await
    }

    /// Up to [`USERS_PER_CALL`] users at once. Restricted users and ids osu! doesn't know are left out.
    ///
    /// # Panics
    ///
    /// When asked for more than [`USERS_PER_CALL`] users.
    pub async fn find_users_with_ids(
        &self,
        token: &str,
        osu_ids: &[u32],
    ) -> Result<Vec<Me>, OsuError> {
        assert!(
            osu_ids.len() <= USERS_PER_CALL,
            "osu! gives at most {USERS_PER_CALL} users at once"
        );
        if osu_ids.is_empty() {
            return Ok(Vec::new());
        }

        #[derive(Deserialize)]
        struct Users {
            #[serde(default)]
            users: Option<Vec<Me>>,
        }

        let ids = osu_ids
            .iter()
            .map(|it| format!("ids%5B%5D={it}"))
            .collect::<Vec<_>>()
            .join("&");
        self.get(&format!("/users?{ids}"), token, OsuWait::Background)
            .await
            .and_then(|body| parse::<Users>(&body))
            .map(|it| it.users.unwrap_or_default())
            .map_err(|failure| {
                OsuError::unavailable(
                    format!("Unable to get {} users from the osu api", osu_ids.len()),
                    failure,
                )
            })
    }

    /// The ids of everyone in a group, of every gamemode. Not part of the api, the page of the group on the website has them
    /// as JSON. Fails when the page has no users, like when osu! changed it.
    pub async fn find_group_members(&self, group_id: u32) -> Result<Vec<u32>, OsuError> {
        let uri = format!("{}/groups/{group_id}", self.settings.base_url);

        let body = self
            .send(&format!("GET {uri}"), None, || {
                self.http.get(&uri).header(ACCEPT, "text/html")
            })
            .await
            .map_err(|failure| {
                OsuError::unavailable(
                    format!("Unable to get the members of group {group_id} from osu!"),
                    failure,
                )
            })?;

        let no_users = || OsuError::Unavailable {
            message: format!("The page of group {group_id} on osu! has no users"),
            cause: None,
        };
        let json = group_users(&body).ok_or_else(no_users)?;

        #[derive(Deserialize)]
        struct GroupMember {
            #[serde(deserialize_with = "super::model::flexible::id")]
            id: u32,
        }

        let members = parse::<Vec<GroupMember>>(json).map_err(|failure| {
            OsuError::unavailable(
                format!("The users on the page of group {group_id} on osu! can't be read"),
                failure,
            )
        })?;
        Ok(members.into_iter().map(|it| it.id).collect())
    }

    /// A page of who joined or left a group, newest first. Not part of the api, but the website answers with JSON when asked
    /// to. `cursor` is that of the page before, `None` for the newest.
    pub async fn find_group_history(
        &self,
        group_id: u32,
        cursor: Option<&str>,
    ) -> Result<GroupHistory, OsuError> {
        let after = cursor
            .map(|it| format!("&cursor_string={}", form_encode(it)))
            .unwrap_or_default();
        let uri = format!(
            "{}/groups/history?group_id={group_id}{after}",
            self.settings.base_url
        );

        self.send(&format!("GET {uri}"), None, || {
            self.http.get(&uri).header(ACCEPT, "application/json")
        })
        .await
        .and_then(|body| parse(&body))
        .map_err(|failure| {
            OsuError::unavailable(
                format!("Unable to get the history of group {group_id} from osu!"),
                failure,
            )
        })
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        token: &str,
        message: &str,
    ) -> Result<T, OsuError> {
        self.get(path, token, OsuWait::Background)
            .await
            .and_then(|body| parse(&body))
            .map_err(|failure| OsuError::unavailable(message, failure))
    }
}

fn parse<T: DeserializeOwned>(body: &str) -> Result<T, Failure> {
    serde_json::from_str(body).map_err(|ex| Failure::Unexpected(ex.to_string()))
}

/// The JSON of the members on the page of a group, like the regex `<script id="json-users" ...>(.*?)</script>` of the
/// Kotlin backend
fn group_users(page: &str) -> Option<&str> {
    let start = page.find(GROUP_USERS_START)? + GROUP_USERS_START.len();
    let length = page[start..].find(GROUP_USERS_END)?;
    Some(&page[start..start + length])
}

/// Like Java's `URLEncoder.encode(text, UTF_8)`: letters, digits and `.-*_` as they are, a space as `+`, anything else as
/// `%XX` of its UTF-8 bytes
pub fn form_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => {
                encoded.push(byte as char)
            }
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// With the reason a request failed, like a timeout, which reqwest's own text leaves out
fn describe(ex: &reqwest::Error) -> String {
    let mut text = if ex.is_timeout() {
        format!("timed out: {ex}")
    } else {
        ex.to_string()
    };
    let mut source = std::error::Error::source(ex);
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}

/// reqwest is built without a crypto provider of its own, it uses ring like mongodb
fn install_crypto_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        // Fails only when another one is installed already, which works as well
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}
