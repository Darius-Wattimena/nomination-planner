//! Showing the bot as online: a connection to Discord's gateway that does nothing else.
//!
//! A bot is online in the member list while it holds a gateway connection. The planner gets its slash commands over HTTP
//! (`interactions.rs`) and posts with the REST API (`client.rs`), so this connection only says who the bot is (Identify,
//! with no intents, so Discord sends it no events), sets the presence, and keeps beating. Anything Discord dispatches
//! anyway is ignored: with an Interactions Endpoint URL set, Discord sends interactions there and never over the gateway
//! (its docs: "you can only receive Interactions one of the two ways"), and even if one arrived here it would not be
//! handled, so nothing is answered twice.
//!
//! It follows Discord's rules for a gateway client (`docs.discord.com/developers/events/gateway`):
//!
//! - the address comes from `GET /gateway/bot`, with `v=10&encoding=json`;
//! - the first heartbeat is sent after a random part of the interval from Hello, the next ones every interval; a heartbeat
//!   that isn't acknowledged before the next one is due means the connection is dead: it is closed with 4000 (not 1000,
//!   which would end the session) and resumed;
//! - Reconnect (op 7), a dropped connection and Invalid Session (op 9) with `d: true` resume the session (its id, the
//!   `resume_gateway_url` and the last sequence number); Invalid Session with `d: false`, 4007 and 4009 identify again, after
//!   1 to 5 seconds;
//! - close codes that mean the token, shard or intents are wrong (4004, 4010–4014), or a token `GET /gateway/bot` refuses,
//!   stop it with an error in the log, without trying again;
//! - failed attempts wait longer each time (1 s doubling up to 2 minutes); identifying waits for `session_start_limit` and
//!   at least 5 seconds after the last Identify (one shard, `max_concurrency` 1 or more).
//!
//! It never stops the planner: it runs in its own task, logs what goes wrong and tries again. Stopping it
//! ([`Presence::shutdown`]) closes with 1000, so the bot shows as offline straight away instead of after Discord's timeout.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::rest::{DiscordApi, DiscordError};

/// What the bot is shown doing: "Watching the planner".
pub const ACTIVITY: &str = "the planner";

/// Close codes after which connecting again can't work: authentication failed, invalid shard, sharding required, invalid
/// API version, invalid intents, disallowed intents. Discord's table marks them "reconnect: false".
pub const FATAL_CLOSE_CODES: [u16; 6] = [4004, 4010, 4011, 4012, 4013, 4014];

/// Close codes after which the session is gone and the bot identifies again: invalid sequence, session timed out.
const NEW_SESSION_CLOSE_CODES: [u16; 2] = [4007, 4009];

/// The close code when the planner drops a connection it wants to resume. Anything but 1000 and 1001 keeps the session.
const CLOSE_TO_RESUME: u16 = 4000;

mod op {
    pub const DISPATCH: u64 = 0;
    pub const HEARTBEAT: u64 = 1;
    pub const IDENTIFY: u64 = 2;
    pub const RESUME: u64 = 6;
    pub const RECONNECT: u64 = 7;
    pub const INVALID_SESSION: u64 = 9;
    pub const HELLO: u64 = 10;
    pub const HEARTBEAT_ACK: u64 = 11;
}

/// The waits, Discord's by default. Tests make them short.
#[derive(Debug, Clone)]
pub struct PresenceSettings {
    /// The first wait after a failed attempt, doubled after each one that fails in a row
    pub backoff_min: Duration,
    /// The longest wait between attempts
    pub backoff_max: Duration,
    /// The shortest time between two Identifies
    pub identify_interval: Duration,
    /// How long to wait before identifying after Invalid Session `false`, 4007 or 4009: a random time in this range
    pub new_session_wait: (Duration, Duration),
    /// How long connecting, and then Hello, may take
    pub connect_timeout: Duration,
    /// The part of the heartbeat interval before the first heartbeat, random when `None` as Discord asks
    pub first_heartbeat_jitter: Option<f64>,
}

impl Default for PresenceSettings {
    fn default() -> Self {
        Self {
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(120),
            identify_interval: Duration::from_secs(5),
            new_session_wait: (Duration::from_secs(1), Duration::from_secs(5)),
            connect_timeout: Duration::from_secs(30),
            first_heartbeat_jitter: None,
        }
    }
}

/// Where the connection is, for the log and for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenceState {
    /// Connecting, identifying, resuming or waiting to try again
    Connecting,
    /// Identified or resumed: the bot shows as online
    Online,
    /// Stopped for good: shut down, or Discord refused the token, shard or intents (the close code, when there was one)
    Stopped(StopReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    Shutdown,
    /// Discord closed with a code that means connecting again can't work
    Fatal(u16),
    /// `GET /gateway/bot` refused the token
    Unauthorized,
}

/// The running connection. Dropping it stops it too, without waiting; [`Presence::shutdown`] waits until it closed.
pub struct Presence {
    stop: watch::Sender<bool>,
    state: watch::Receiver<PresenceState>,
    task: JoinHandle<()>,
}

impl Presence {
    /// Starts connecting in the background and returns at once.
    pub fn start(api: Arc<DiscordApi>, token: &str, settings: PresenceSettings) -> Presence {
        // tokio-tungstenite builds its rustls config with the installed provider: ring, like the other clients
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (stop, stop_rx) = watch::channel(false);
        let (state_tx, state) = watch::channel(PresenceState::Connecting);
        let gateway = Gateway {
            api,
            token: token.to_string(),
            settings,
            stop: stop_rx,
            state: state_tx,
            session: None,
            last_identify: None,
        };
        let task = tokio::spawn(gateway.run());
        Presence { stop, state, task }
    }

    /// Follows where the connection is.
    pub fn state(&self) -> watch::Receiver<PresenceState> {
        self.state.clone()
    }

    /// Closes the connection with 1000, so the bot shows as offline, and waits for the task (at most 3 seconds).
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        let mut task = self.task;
        if timeout(Duration::from_secs(3), &mut task).await.is_err() {
            task.abort();
        }
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The session to resume.
#[derive(Debug, Clone)]
struct Session {
    id: String,
    resume_url: String,
    seq: Option<u64>,
}

struct Gateway {
    api: Arc<DiscordApi>,
    token: String,
    settings: PresenceSettings,
    stop: watch::Receiver<bool>,
    state: watch::Sender<PresenceState>,
    session: Option<Session>,
    last_identify: Option<Instant>,
}

/// How a connection ended.
#[derive(Debug)]
enum Ended {
    /// Connect again and resume the session, or identify when there is none
    Reconnect,
    /// The session is gone: identify again after a short random wait
    NewSession,
    Stop(StopReason),
}

#[derive(Deserialize)]
struct GatewayBot {
    url: String,
    session_start_limit: Option<SessionStartLimit>,
}

#[derive(Deserialize)]
struct SessionStartLimit {
    remaining: u64,
    /// Milliseconds until `remaining` is filled again
    reset_after: u64,
}

#[derive(Deserialize)]
struct Payload {
    op: u64,
    #[serde(default)]
    d: Value,
    s: Option<u64>,
    t: Option<String>,
}

impl Gateway {
    async fn run(mut self) {
        // Failed attempts in a row; a connection that got online starts again at 0
        let mut failures: u32 = 0;
        loop {
            if *self.stop.borrow() {
                break;
            }
            let _ = self.state.send(PresenceState::Connecting);
            let (ended, was_online) = self.connect_once().await;
            failures = if was_online { 0 } else { failures + 1 };
            let wait = match ended {
                Ended::Stop(reason) => {
                    let _ = self.state.send(PresenceState::Stopped(reason));
                    return;
                }
                Ended::Reconnect => backoff(&self.settings, failures),
                Ended::NewSession => {
                    self.session = None;
                    let (low, high) = self.settings.new_session_wait;
                    backoff(&self.settings, failures).max(random_between(low, high))
                }
            };
            if !wait.is_zero() {
                tracing::debug!(
                    "Discord gateway: connecting again in {} ms",
                    wait.as_millis()
                );
                if self.stopped_during(wait).await {
                    break;
                }
            }
        }
        let _ = self
            .state
            .send(PresenceState::Stopped(StopReason::Shutdown));
    }

    /// Waits, or less when stopped. True when stopped.
    async fn stopped_during(&mut self, wait: Duration) -> bool {
        let mut stop = self.stop.clone();
        tokio::select! {
            _ = sleep(wait) => false,
            _ = stopping(&mut stop) => true,
        }
    }

    /// One connection, from connecting until it ends. Also says whether it got online.
    async fn connect_once(&mut self) -> (Ended, bool) {
        let resuming = self.session.clone();
        let url = match &resuming {
            Some(session) => session.resume_url.clone(),
            None => match self.prepare_identify().await {
                Ok(Some(url)) => url,
                Ok(None) => return (Ended::Stop(StopReason::Shutdown), false),
                Err(ended) => return (ended, false),
            },
        };
        let url = gateway_address(&url);
        // Discord's messages to this connection are small (no intents), but Ready lists every server the bot is in
        let config = WebSocketConfig::default()
            .read_buffer_size(16 * 1024)
            .write_buffer_size(0)
            .max_message_size(Some(16 << 20));
        let connecting =
            tokio_tungstenite::connect_async_with_config(url.as_str(), Some(config), true);
        let mut socket = match timeout(self.settings.connect_timeout, connecting).await {
            Ok(Ok((socket, _))) => socket,
            Ok(Err(error)) => {
                tracing::warn!("Discord gateway: couldn't connect to {url}: {error}");
                return (Ended::Reconnect, false);
            }
            Err(_) => {
                tracing::warn!("Discord gateway: connecting to {url} timed out");
                return (Ended::Reconnect, false);
            }
        };
        let interval = match timeout(self.settings.connect_timeout, read_hello(&mut socket)).await {
            Ok(Ok(interval)) => interval,
            Ok(Err(ended)) => return (ended, false),
            Err(_) => {
                tracing::warn!("Discord gateway: no Hello");
                close(&mut socket, CLOSE_TO_RESUME).await;
                return (Ended::Reconnect, false);
            }
        };
        let hello = match &resuming {
            Some(session) => json!({
                "op": op::RESUME,
                "d": {"token": self.token, "session_id": session.id, "seq": session.seq},
            }),
            None => {
                self.last_identify = Some(Instant::now());
                identify(&self.token)
            }
        };
        if let Err(error) = socket.send(Message::text(hello.to_string())).await {
            tracing::warn!("Discord gateway: couldn't identify: {error}");
            return (Ended::Reconnect, false);
        }
        self.beat(&mut socket, interval).await
    }

    /// Before identifying: waits for Discord's identify limits and asks for the gateway's address. `Ok(None)` when stopped
    /// while waiting.
    async fn prepare_identify(&mut self) -> Result<Option<String>, Ended> {
        if let Some(last) = self.last_identify {
            let next = last + self.settings.identify_interval;
            if next > Instant::now() && self.stopped_during(next - Instant::now()).await {
                return Ok(None);
            }
        }
        let gateway: GatewayBot = match self.api.call(Method::GET, "/gateway/bot", None).await {
            Ok(gateway) => gateway,
            Err(DiscordError::Status { status, .. }) if status == 401 => {
                tracing::error!(
                    "Discord gateway: Discord refuses the bot token, so the bot stays offline. Check discord.token"
                );
                return Err(Ended::Stop(StopReason::Unauthorized));
            }
            Err(error) => {
                tracing::warn!("Discord gateway: couldn't get its address: {error}");
                return Err(Ended::Reconnect);
            }
        };
        if let Some(limit) = gateway.session_start_limit
            && limit.remaining == 0
        {
            let wait = Duration::from_millis(limit.reset_after);
            tracing::warn!(
                "Discord gateway: no identifies left for today, waiting {} minutes",
                wait.as_secs() / 60
            );
            if self.stopped_during(wait).await {
                return Ok(None);
            }
        }
        Ok(Some(gateway.url))
    }

    /// Heartbeats and reads until the connection ends.
    async fn beat(&mut self, socket: &mut Socket, interval: Duration) -> (Ended, bool) {
        let jitter = self
            .settings
            .first_heartbeat_jitter
            .unwrap_or_else(random_fraction);
        let mut next_beat = Instant::now() + interval.mul_f64(jitter.clamp(0.0, 1.0));
        let mut acked = true;
        let mut online = false;
        let mut stop = self.stop.clone();
        loop {
            tokio::select! {
                _ = sleep_until(next_beat) => {
                    if !acked {
                        tracing::warn!("Discord gateway: heartbeat not acknowledged, connecting again");
                        close(socket, CLOSE_TO_RESUME).await;
                        return (Ended::Reconnect, online);
                    }
                    if let Err(error) = self.send_heartbeat(socket).await {
                        tracing::warn!("Discord gateway: couldn't send a heartbeat: {error}");
                        return (Ended::Reconnect, online);
                    }
                    acked = false;
                    next_beat += interval;
                }
                _ = stopping(&mut stop) => {
                    close(socket, 1000).await;
                    return (Ended::Stop(StopReason::Shutdown), online);
                }
                message = socket.next() => {
                    let text = match message {
                        Some(Ok(Message::Text(text))) => text,
                        Some(Ok(Message::Close(frame))) => {
                            let code = frame.map(|frame| u16::from(frame.code));
                            return (self.closed(code), online);
                        }
                        Some(Ok(_)) => continue,
                        Some(Err(error)) => {
                            tracing::warn!("Discord gateway: connection lost: {error}");
                            return (Ended::Reconnect, online);
                        }
                        None => {
                            tracing::warn!("Discord gateway: connection closed");
                            return (Ended::Reconnect, online);
                        }
                    };
                    let Ok(payload) = serde_json::from_str::<Payload>(&text) else {
                        tracing::warn!("Discord gateway: unreadable message");
                        continue;
                    };
                    match payload.op {
                        op::DISPATCH => {
                            if let (Some(seq), Some(session)) = (payload.s, self.session.as_mut()) {
                                session.seq = Some(seq);
                            }
                            match payload.t.as_deref() {
                                Some("READY") => {
                                    self.ready(&payload.d, payload.s);
                                    online = true;
                                    let _ = self.state.send(PresenceState::Online);
                                }
                                Some("RESUMED") => {
                                    tracing::info!("Discord gateway: resumed, the bot is online");
                                    online = true;
                                    let _ = self.state.send(PresenceState::Online);
                                }
                                // Nothing else is handled: no intents, and interactions come over HTTP
                                other => tracing::debug!("Discord gateway: ignoring {other:?}"),
                            }
                        }
                        op::HEARTBEAT => {
                            if let Err(error) = self.send_heartbeat(socket).await {
                                tracing::warn!("Discord gateway: couldn't send a heartbeat: {error}");
                                return (Ended::Reconnect, online);
                            }
                        }
                        op::HEARTBEAT_ACK => acked = true,
                        op::RECONNECT => {
                            tracing::info!("Discord gateway: Discord asks to reconnect");
                            close(socket, CLOSE_TO_RESUME).await;
                            return (Ended::Reconnect, true);
                        }
                        op::INVALID_SESSION => {
                            close(socket, CLOSE_TO_RESUME).await;
                            return if payload.d.as_bool() == Some(true) && self.session.is_some() {
                                tracing::info!("Discord gateway: session invalid but resumable");
                                (Ended::Reconnect, online)
                            } else {
                                tracing::info!("Discord gateway: session invalid, identifying again");
                                (Ended::NewSession, online)
                            };
                        }
                        other => tracing::debug!("Discord gateway: ignoring op {other}"),
                    }
                }
            }
        }
    }

    fn ready(&mut self, d: &Value, seq: Option<u64>) {
        let id = d["session_id"].as_str().unwrap_or_default().to_string();
        let resume_url = d["resume_gateway_url"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let name = d["user"]["username"].as_str().unwrap_or("the bot");
        tracing::info!("Discord gateway: {name} is online");
        self.session = (!id.is_empty() && !resume_url.is_empty()).then_some(Session {
            id,
            resume_url,
            seq,
        });
    }

    async fn send_heartbeat(
        &self,
        socket: &mut Socket,
    ) -> Result<(), tokio_tungstenite::tungstenite::Error> {
        let seq = self.session.as_ref().and_then(|session| session.seq);
        let beat = json!({"op": op::HEARTBEAT, "d": seq});
        socket.send(Message::text(beat.to_string())).await
    }

    /// What to do after Discord closed the connection.
    fn closed(&mut self, code: Option<u16>) -> Ended {
        match code {
            Some(code) if FATAL_CLOSE_CODES.contains(&code) => {
                tracing::error!(
                    "Discord gateway: closed with {code}, which won't work again ({}), so the bot stays offline",
                    match code {
                        4004 => "the bot token is wrong, check discord.token",
                        4013 | 4014 => "the intents are refused",
                        _ => "wrong shard or API version",
                    }
                );
                Ended::Stop(StopReason::Fatal(code))
            }
            Some(code) if NEW_SESSION_CLOSE_CODES.contains(&code) => {
                tracing::info!("Discord gateway: closed with {code}, identifying again");
                Ended::NewSession
            }
            code => {
                tracing::info!("Discord gateway: closed with {code:?}, connecting again");
                Ended::Reconnect
            }
        }
    }
}

/// Ends when the planner stops (or the [`Presence`] was dropped).
async fn stopping(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// Reads until Hello and gives its heartbeat interval.
async fn read_hello(socket: &mut Socket) -> Result<Duration, Ended> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => {
                let Ok(payload) = serde_json::from_str::<Payload>(&text) else {
                    continue;
                };
                if payload.op == op::HELLO {
                    let millis = payload.d["heartbeat_interval"].as_u64().unwrap_or(41_250);
                    return Ok(Duration::from_millis(millis.max(1)));
                }
            }
            Some(Ok(Message::Close(frame))) => {
                let code = frame.map(|frame| u16::from(frame.code));
                if let Some(code) = code.filter(|code| FATAL_CLOSE_CODES.contains(code)) {
                    tracing::error!(
                        "Discord gateway: closed with {code} before Hello, so the bot stays offline"
                    );
                    return Err(Ended::Stop(StopReason::Fatal(code)));
                }
                return Err(Ended::Reconnect);
            }
            Some(Ok(_)) => continue,
            Some(Err(error)) => {
                tracing::warn!("Discord gateway: connection lost before Hello: {error}");
                return Err(Ended::Reconnect);
            }
            None => return Err(Ended::Reconnect),
        }
    }
}

/// The Identify payload: no intents, online and watching the planner.
pub fn identify(token: &str) -> Value {
    json!({
        "op": op::IDENTIFY,
        "d": {
            "token": token,
            "intents": 0,
            "properties": {"os": std::env::consts::OS, "browser": "bnplanner", "device": "bnplanner"},
            "presence": {
                "since": null,
                "activities": [{"name": ACTIVITY, "type": 3}],
                "status": "online",
                "afk": false,
            },
        },
    })
}

/// The address to connect to, with the API version and JSON.
fn gateway_address(url: &str) -> String {
    if url.contains('?') {
        format!("{url}&v=10&encoding=json")
    } else {
        format!("{}/?v=10&encoding=json", url.trim_end_matches('/'))
    }
}

async fn close(socket: &mut Socket, code: u16) {
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: "".into(),
    };
    // Don't wait long for Discord's answer: the connection is dropped anyway
    let _ = timeout(Duration::from_secs(2), socket.close(Some(frame))).await;
}

/// The wait before attempt `failures + 1`: none after a connection that was online, then doubling.
fn backoff(settings: &PresenceSettings, failures: u32) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    let doubled = settings
        .backoff_min
        .saturating_mul(1u32 << (failures - 1).min(16));
    let wait = doubled.min(settings.backoff_max);
    // Up to a quarter more, so many restarts don't all come back at once
    wait + wait.mul_f64(random_fraction() / 4.0)
}

fn random_between(low: Duration, high: Duration) -> Duration {
    low + high.saturating_sub(low).mul_f64(random_fraction())
}

/// A random number from 0 to 1, from the standard library's random hash keys: enough for jitter.
fn random_fraction() -> f64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(Instant::now().elapsed().as_nanos() as u64);
    (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_address_has_version_and_encoding() {
        assert_eq!(
            gateway_address("wss://gateway.discord.gg"),
            "wss://gateway.discord.gg/?v=10&encoding=json"
        );
        assert_eq!(
            gateway_address("wss://gateway-us-east1-b.discord.gg/"),
            "wss://gateway-us-east1-b.discord.gg/?v=10&encoding=json"
        );
        assert_eq!(
            gateway_address("ws://127.0.0.1:1/?x=1"),
            "ws://127.0.0.1:1/?x=1&v=10&encoding=json"
        );
    }

    #[test]
    fn backoff_doubles_up_to_the_most() {
        let settings = PresenceSettings::default();
        assert_eq!(backoff(&settings, 0), Duration::ZERO);
        let first = backoff(&settings, 1);
        assert!(first >= Duration::from_secs(1) && first <= Duration::from_millis(1250));
        let fourth = backoff(&settings, 4);
        assert!(fourth >= Duration::from_secs(8) && fourth <= Duration::from_secs(10));
        let late = backoff(&settings, 40);
        assert!(late >= Duration::from_secs(120) && late <= Duration::from_secs(150));
    }

    #[test]
    fn random_fraction_is_between_0_and_1() {
        for _ in 0..1000 {
            let value = random_fraction();
            assert!((0.0..1.0).contains(&value));
        }
    }
}
