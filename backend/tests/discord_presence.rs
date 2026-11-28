//! The gateway connection that shows the bot as online (`src/discord/presence.rs`), against a fake gateway: a websocket
//! server on a random port, named by a fake Discord's `GET /gateway/bot`.

mod common;
mod fake_discord;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use bnplanner::TestHooks;
use bnplanner::config::Config;
use bnplanner::discord::DiscordApi;
use bnplanner::discord::presence::{
    FATAL_CLOSE_CODES, Presence, PresenceSettings, PresenceState, StopReason,
};
use common::TestDb;
use ed25519_dalek::SigningKey;
use fake_discord::{Answer, FakeDiscord};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    Request as WsRequest, Response as WsResponse,
};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tower::ServiceExt;

const TOKEN: &str = "made-up-token";
const SESSION: &str = "session-1";

/// A gateway: hands each connection to the test, with the path and query it was opened on.
struct FakeGateway {
    url: String,
    connections: mpsc::UnboundedReceiver<Connection>,
}

struct Connection {
    /// Path and query, like `/?v=10&encoding=json`, or `/resume/?v=10&encoding=json` for the resume address
    path: String,
    ws: WebSocketStream<TcpStream>,
}

impl FakeGateway {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (sender, connections) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let sender = sender.clone();
                tokio::spawn(async move {
                    let (path_tx, path_rx) = std::sync::mpsc::channel();
                    // The handshake's own signature, whose error type is large
                    #[allow(clippy::result_large_err)]
                    let callback = move |request: &WsRequest, response: WsResponse| {
                        let path = request.uri().path_and_query().map(|p| p.to_string());
                        let _ = path_tx.send(path.unwrap_or_default());
                        Ok(response)
                    };
                    if let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, callback).await {
                        let path = path_rx.recv().unwrap_or_default();
                        let _ = sender.send(Connection { path, ws });
                    }
                });
            }
        });
        Self { url, connections }
    }

    fn resume_url(&self) -> String {
        format!("{}/resume", self.url)
    }

    /// The next connection, within 5 seconds.
    async fn next(&mut self) -> Connection {
        timeout(Duration::from_secs(5), self.connections.recv())
            .await
            .expect("the bot connects")
            .unwrap()
    }

    /// No connection within `wait`.
    async fn none_within(&mut self, wait: Duration) {
        if let Ok(Some(connection)) = timeout(wait, self.connections.recv()).await {
            panic!("connected again, on {}", connection.path);
        }
    }
}

impl Connection {
    async fn send(&mut self, payload: Value) {
        self.ws
            .send(Message::text(payload.to_string()))
            .await
            .unwrap();
    }

    async fn hello(&mut self, interval_millis: u64) {
        self.send(
            json!({"op": 10, "d": {"heartbeat_interval": interval_millis}, "s": null, "t": null}),
        )
        .await;
    }

    /// The next payload the bot sends, within 5 seconds. Panics on a close.
    async fn receive(&mut self) -> Value {
        match self.receive_or_close().await {
            Ok(payload) => payload,
            Err(code) => panic!("closed with {code:?}"),
        }
    }

    /// The next payload, or the close code when the bot closes.
    async fn receive_or_close(&mut self) -> Result<Value, Option<u16>> {
        loop {
            let message = timeout(Duration::from_secs(5), self.ws.next())
                .await
                .expect("the bot sends something");
            match message {
                Some(Ok(Message::Text(text))) => return Ok(serde_json::from_str(&text).unwrap()),
                Some(Ok(Message::Close(frame))) => {
                    return Err(frame.map(|frame| u16::from(frame.code)));
                }
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return Err(None),
            }
        }
    }

    async fn ready(&mut self, resume_url: &str, seq: u64) {
        self.send(json!({
            "op": 0,
            "t": "READY",
            "s": seq,
            "d": {
                "v": 10,
                "user": {"id": "1", "username": "planner-bot"},
                "guilds": [],
                "session_id": SESSION,
                "resume_gateway_url": resume_url,
                "application": {"id": "1"},
            },
        }))
        .await;
    }

    async fn ack(&mut self) {
        self.send(json!({"op": 11})).await;
    }

    async fn close(&mut self, code: u16) {
        let frame = CloseFrame {
            code: code.into(),
            reason: "".into(),
        };
        let _ = self.ws.close(Some(frame)).await;
    }

    /// Hello, Identify, Ready with sequence 1: the bot is online. Gives the Identify.
    async fn identified(&mut self, gateway: &FakeGateway, interval_millis: u64) -> Value {
        self.hello(interval_millis).await;
        let identify = self.receive().await;
        assert_eq!(identify["op"], 2, "{identify}");
        self.ready(&gateway.resume_url(), 1).await;
        identify
    }
}

/// A fake Discord whose `GET /gateway/bot` names the gateway.
async fn discord_naming(gateway_url: &str) -> FakeDiscord {
    let url = gateway_url.to_string();
    FakeDiscord::start(move |request| {
        if request.method == "GET" && request.path == "/gateway/bot" {
            Answer::ok(json!({
                "url": url,
                "shards": 1,
                "session_start_limit": {"total": 1000, "remaining": 999, "reset_after": 0, "max_concurrency": 1},
            }))
        } else {
            Answer::status(404, json!({"message": "404: Not Found", "code": 0}))
        }
    })
    .await
}

fn quick() -> PresenceSettings {
    PresenceSettings {
        backoff_min: Duration::from_millis(20),
        backoff_max: Duration::from_millis(100),
        identify_interval: Duration::ZERO,
        new_session_wait: (Duration::from_millis(10), Duration::from_millis(20)),
        connect_timeout: Duration::from_secs(2),
        first_heartbeat_jitter: Some(0.0),
    }
}

/// A gateway, a fake Discord naming it, and the presence connecting to them.
async fn start(settings: PresenceSettings) -> (FakeGateway, FakeDiscord, Presence) {
    let gateway = FakeGateway::start().await;
    let discord = discord_naming(&gateway.url).await;
    let api = DiscordApi::with_base_url(TOKEN, &discord.url);
    let presence = Presence::start(api, TOKEN, settings);
    (gateway, discord, presence)
}

async fn wait_for_state(state: &mut watch::Receiver<PresenceState>, expected: PresenceState) {
    let reached = timeout(
        Duration::from_secs(5),
        state.wait_for(|state| *state == expected),
    )
    .await
    .is_ok();
    assert!(reached, "never {expected:?}, still {:?}", *state.borrow());
}

#[tokio::test]
async fn identifies_with_no_intents_and_shows_online() {
    let (mut gateway, discord, presence) = start(quick()).await;
    let mut state = presence.state();
    let mut connection = gateway.next().await;
    assert_eq!(connection.path, "/?v=10&encoding=json");

    let identify = connection.identified(&gateway, 10_000).await;
    let d = &identify["d"];
    assert_eq!(d["token"], TOKEN);
    assert_eq!(d["intents"], 0);
    assert_eq!(d["properties"]["browser"], "bnplanner");
    assert_eq!(d["properties"]["device"], "bnplanner");
    assert_eq!(d["presence"]["status"], "online");
    assert_eq!(d["presence"]["afk"], false);
    assert_eq!(
        d["presence"]["activities"],
        json!([{"name": "the planner", "type": 3}])
    );
    wait_for_state(&mut state, PresenceState::Online).await;

    let calls = discord.requests();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/gateway/bot");
    assert_eq!(calls[0].authorization.as_deref(), Some("Bot made-up-token"));
    presence.shutdown().await;
}

#[tokio::test]
async fn heartbeats_after_the_jitter_then_every_interval() {
    let settings = PresenceSettings {
        first_heartbeat_jitter: Some(0.5),
        ..quick()
    };
    let (mut gateway, _discord, presence) = start(settings).await;
    let mut connection = gateway.next().await;
    let hello_at = Instant::now();
    connection.identified(&gateway, 400).await;

    let first = connection.receive().await;
    let first_at = hello_at.elapsed();
    assert_eq!(
        first,
        json!({"op": 1, "d": 1}),
        "with the last sequence number"
    );
    assert!(
        first_at >= Duration::from_millis(180) && first_at < Duration::from_millis(350),
        "first heartbeat after half the interval, was {first_at:?}"
    );
    connection.ack().await;

    let second = connection.receive().await;
    let between = hello_at.elapsed() - first_at;
    assert_eq!(second["op"], 1);
    assert!(
        between >= Duration::from_millis(350) && between < Duration::from_millis(550),
        "then every interval, was {between:?}"
    );
    presence.shutdown().await;
}

#[tokio::test]
async fn first_heartbeat_jitter_is_random_by_default() {
    let mut firsts = Vec::new();
    for _ in 0..4 {
        let settings = PresenceSettings {
            first_heartbeat_jitter: None,
            ..quick()
        };
        let (mut gateway, _discord, presence) = start(settings).await;
        let mut connection = gateway.next().await;
        let hello_at = Instant::now();
        connection.identified(&gateway, 600).await;
        assert_eq!(connection.receive().await["op"], 1);
        let first = hello_at.elapsed();
        assert!(
            first < Duration::from_millis(700),
            "within the interval, was {first:?}"
        );
        firsts.push(first);
        presence.shutdown().await;
    }
    let spread = firsts
        .iter()
        .max()
        .unwrap()
        .saturating_sub(*firsts.iter().min().unwrap());
    assert!(
        spread > Duration::from_millis(20),
        "not always the same wait: {firsts:?}"
    );
}

#[tokio::test]
async fn heartbeats_at_once_when_asked() {
    let (mut gateway, _discord, presence) = start(quick()).await;
    let mut connection = gateway.next().await;
    connection.identified(&gateway, 60_000).await;
    // The first heartbeat (jitter 0) comes straight away
    assert_eq!(connection.receive().await["op"], 1);
    connection.ack().await;

    connection.send(json!({"op": 1, "d": null})).await;
    assert_eq!(connection.receive().await, json!({"op": 1, "d": 1}));
    presence.shutdown().await;
}

#[tokio::test]
async fn missing_heartbeat_ack_reconnects_and_resumes() {
    let (mut gateway, _discord, presence) = start(quick()).await;
    let mut connection = gateway.next().await;
    connection.identified(&gateway, 200).await;
    assert_eq!(connection.receive().await["op"], 1);
    // No ACK: at the next beat the connection is dead
    assert_eq!(
        connection.receive_or_close().await,
        Err(Some(4000)),
        "closed without ending the session"
    );

    let mut again = gateway.next().await;
    assert_eq!(again.path, "/resume/?v=10&encoding=json");
    again.hello(10_000).await;
    let resume = again.receive().await;
    assert_eq!(
        resume,
        json!({"op": 6, "d": {"token": TOKEN, "session_id": SESSION, "seq": 1}})
    );
    presence.shutdown().await;
}

#[tokio::test]
async fn reconnect_resumes_with_the_last_sequence_number() {
    let (mut gateway, discord, presence) = start(quick()).await;
    let mut state = presence.state();
    let mut connection = gateway.next().await;
    connection.identified(&gateway, 60_000).await;
    // An event the planner doesn't use still counts for the sequence number
    connection
        .send(json!({"op": 0, "t": "GUILD_CREATE", "s": 5, "d": {"id": "1"}}))
        .await;
    connection.send(json!({"op": 7, "d": null})).await;
    loop {
        match connection.receive_or_close().await {
            Ok(payload) => assert_eq!(payload["op"], 1),
            Err(code) => {
                assert_eq!(code, Some(4000));
                break;
            }
        }
    }

    let mut again = gateway.next().await;
    assert_eq!(again.path, "/resume/?v=10&encoding=json");
    again.hello(60_000).await;
    let resume = again.receive().await;
    assert_eq!(resume["op"], 6);
    assert_eq!(resume["d"]["session_id"], SESSION);
    assert_eq!(resume["d"]["seq"], 5);
    again
        .send(json!({"op": 0, "t": "RESUMED", "s": 6, "d": null}))
        .await;
    wait_for_state(&mut state, PresenceState::Online).await;
    assert_eq!(
        discord.requests().len(),
        1,
        "resuming doesn't ask for the gateway again"
    );
    presence.shutdown().await;
}

#[tokio::test]
async fn resumable_invalid_session_resumes() {
    let (mut gateway, _discord, presence) = start(quick()).await;
    let mut connection = gateway.next().await;
    connection.identified(&gateway, 60_000).await;
    connection.send(json!({"op": 9, "d": true})).await;

    let mut again = gateway.next().await;
    assert_eq!(again.path, "/resume/?v=10&encoding=json");
    again.hello(60_000).await;
    assert_eq!(again.receive().await["op"], 6);
    presence.shutdown().await;
}

#[tokio::test]
async fn invalid_session_identifies_again() {
    let (mut gateway, discord, presence) = start(quick()).await;
    let mut connection = gateway.next().await;
    connection.identified(&gateway, 60_000).await;
    connection.send(json!({"op": 9, "d": false})).await;

    let mut again = gateway.next().await;
    assert_eq!(
        again.path, "/?v=10&encoding=json",
        "a new session starts on the gateway's address"
    );
    again.hello(60_000).await;
    let identify = again.receive().await;
    assert_eq!(identify["op"], 2);
    assert_eq!(identify["d"]["intents"], 0);
    assert_eq!(
        discord.requests().len(),
        2,
        "asks for the gateway again before identifying"
    );

    // A resume that Discord refuses ends the same way
    again.ready(&gateway.resume_url(), 1).await;
    again.close(4000).await;
    let mut third = gateway.next().await;
    assert!(third.path.starts_with("/resume/"));
    third.hello(60_000).await;
    assert_eq!(third.receive().await["op"], 6);
    third.send(json!({"op": 9, "d": false})).await;
    let mut fourth = gateway.next().await;
    assert_eq!(fourth.path, "/?v=10&encoding=json");
    fourth.hello(60_000).await;
    assert_eq!(fourth.receive().await["op"], 2);
    presence.shutdown().await;
}

#[tokio::test]
async fn session_timed_out_identifies_again() {
    for code in [4007, 4009] {
        let (mut gateway, _discord, presence) = start(quick()).await;
        let mut connection = gateway.next().await;
        connection.identified(&gateway, 60_000).await;
        connection.close(code).await;

        let mut again = gateway.next().await;
        assert_eq!(again.path, "/?v=10&encoding=json", "after {code}");
        again.hello(60_000).await;
        assert_eq!(again.receive().await["op"], 2, "after {code}");
        presence.shutdown().await;
    }
}

#[tokio::test]
async fn other_close_codes_and_drops_resume() {
    let (mut gateway, _discord, presence) = start(quick()).await;
    let mut connection = gateway.next().await;
    connection.identified(&gateway, 60_000).await;
    connection.close(4000).await;
    let mut again = gateway.next().await;
    assert!(again.path.starts_with("/resume/"));
    again.hello(60_000).await;
    assert_eq!(again.receive().await["op"], 6);

    // Dropped without a close frame
    drop(again);
    let third = gateway.next().await;
    assert!(third.path.starts_with("/resume/"));
    presence.shutdown().await;
}

#[tokio::test]
async fn fatal_close_codes_stop_without_trying_again() {
    for code in FATAL_CLOSE_CODES {
        let (mut gateway, discord, presence) = start(quick()).await;
        let mut state = presence.state();
        let mut connection = gateway.next().await;
        connection.hello(60_000).await;
        assert_eq!(connection.receive().await["op"], 2);
        connection.close(code).await;

        wait_for_state(&mut state, PresenceState::Stopped(StopReason::Fatal(code))).await;
        gateway.none_within(Duration::from_millis(300)).await;
        assert_eq!(discord.requests().len(), 1, "after {code}");
        presence.shutdown().await;
    }
}

#[tokio::test]
async fn refused_token_stops_without_connecting() {
    let mut gateway = FakeGateway::start().await;
    let discord = FakeDiscord::start(|_| {
        Answer::status(401, json!({"message": "401: Unauthorized", "code": 0}))
    })
    .await;
    let presence = Presence::start(
        DiscordApi::with_base_url(TOKEN, &discord.url),
        TOKEN,
        quick(),
    );
    let mut state = presence.state();
    wait_for_state(&mut state, PresenceState::Stopped(StopReason::Unauthorized)).await;
    gateway.none_within(Duration::from_millis(200)).await;
    assert_eq!(discord.requests().len(), 1);
    presence.shutdown().await;
}

#[tokio::test]
async fn unreachable_gateway_is_tried_again_with_backoff() {
    let url = dropping_gateway().await;
    let discord = discord_naming(&url).await;
    let presence = Presence::start(
        DiscordApi::with_base_url(TOKEN, &discord.url),
        TOKEN,
        quick(),
    );
    let calls = discord.wait_for(4).await;
    assert!(calls.len() >= 4, "keeps trying: {}", calls.len());
    let gaps: Vec<Duration> = calls
        .windows(2)
        .map(|pair| pair[1].at - pair[0].at)
        .collect();
    assert!(
        gaps[0] >= Duration::from_millis(20),
        "waits between attempts: {gaps:?}"
    );
    assert!(
        gaps[2] >= Duration::from_millis(80),
        "longer each time: {gaps:?}"
    );
    assert_eq!(*presence.state().borrow(), PresenceState::Connecting);
    presence.shutdown().await;
}

#[tokio::test]
async fn dispatched_events_are_ignored() {
    let (mut gateway, discord, presence) = start(quick()).await;
    let mut connection = gateway.next().await;
    connection.identified(&gateway, 60_000).await;
    assert_eq!(connection.receive().await["op"], 1);
    connection.ack().await;

    // As if Discord sent an interaction over the gateway: it is neither answered nor handled
    connection
        .send(json!({
            "op": 0, "t": "INTERACTION_CREATE", "s": 2,
            "d": {"id": "9", "application_id": "1", "type": 2, "token": "interaction-token",
                  "data": {"name": "planner", "options": [{"name": "register", "type": 1}]}},
        }))
        .await;
    connection.send(json!({"op": 1, "d": null})).await;
    assert_eq!(
        connection.receive().await,
        json!({"op": 1, "d": 2}),
        "still connected, sequence followed"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        discord.requests().len(),
        1,
        "no call to Discord but GET /gateway/bot"
    );
    presence.shutdown().await;
}

#[tokio::test]
async fn shutdown_closes_with_1000() {
    let (mut gateway, _discord, presence) = start(quick()).await;
    let mut state = presence.state();
    let mut connection = gateway.next().await;
    connection.identified(&gateway, 60_000).await;
    assert_eq!(connection.receive().await["op"], 1);
    wait_for_state(&mut state, PresenceState::Online).await;

    let stopping = tokio::spawn(presence.shutdown());
    assert_eq!(
        connection.receive_or_close().await,
        Err(Some(1000)),
        "ends the session: offline at once"
    );
    stopping.await.unwrap();
    assert_eq!(
        *state.borrow(),
        PresenceState::Stopped(StopReason::Shutdown)
    );
    gateway.none_within(Duration::from_millis(200)).await;
}

/// A gateway that can't be reached: it drops every connection straight away. (A closed port takes Windows 2 seconds to
/// refuse.)
async fn dropping_gateway() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    url
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The planner with Discord and presence on, its gateway out of reach: it starts, serves, and stops.
#[tokio::test]
async fn backend_starts_and_serves_when_the_gateway_cant_be_reached() {
    let url = dropping_gateway().await;
    let discord = discord_naming(&url).await;
    let db = TestDb::new().await;
    let mut config = Config {
        mongodb: common::test_mongo(),
        ..Default::default()
    };
    config.mongodb.db = db.name().to_string();
    config.discord.enabled = true;
    config.discord.token = TOKEN.into();
    config.discord.public_key = hex(SigningKey::from_bytes(&[7; 32]).verifying_key().as_bytes());
    assert!(config.discord.presence, "on by default");
    let hooks = TestHooks {
        discord_api_url: Some(discord.url.clone()),
        presence: true,
        ..Default::default()
    };
    let app = timeout(Duration::from_secs(20), bnplanner::build(&config, hooks))
        .await
        .expect("starts without waiting for the gateway")
        .unwrap();
    let presence = app
        .discord
        .as_ref()
        .unwrap()
        .presence
        .as_ref()
        .expect("presence is on");
    assert_eq!(*presence.state().borrow(), PresenceState::Connecting);

    let health = app
        .router
        .clone()
        .oneshot(
            Request::get("/actuator/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    // The interactions endpoint is there too: an unsigned call is refused, not unknown
    let interaction = app
        .router
        .clone()
        .oneshot(
            Request::post(bnplanner::discord::interactions::INTERACTIONS_PATH)
                .header("content-type", "application/json")
                .body(Body::from(r#"{"type":1}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(interaction.status(), StatusCode::UNAUTHORIZED);
    assert!(
        discord.wait_for(2).await.len() >= 2,
        "keeps trying the gateway in the background"
    );

    timeout(Duration::from_secs(5), app.shutdown())
        .await
        .expect("stops promptly");
}

#[tokio::test]
async fn presence_can_be_turned_off() {
    let discord = discord_naming("ws://127.0.0.1:1").await;
    let db = TestDb::new().await;
    let mut config = Config {
        mongodb: common::test_mongo(),
        ..Default::default()
    };
    config.mongodb.db = db.name().to_string();
    config.discord.enabled = true;
    config.discord.token = TOKEN.into();
    config.discord.public_key = hex(SigningKey::from_bytes(&[7; 32]).verifying_key().as_bytes());
    config.discord.presence = false;
    let hooks = TestHooks {
        discord_api_url: Some(discord.url.clone()),
        presence: true,
        ..Default::default()
    };
    let app = bnplanner::build(&config, hooks).await.unwrap();
    assert!(app.discord.as_ref().unwrap().presence.is_none());
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Only the gamemode emojis were looked up when starting, the gateway wasn't asked
    assert!(
        discord
            .requests()
            .iter()
            .all(|it| it.path.starts_with("/applications/")),
        "{:?}",
        discord.requests()
    );
    app.shutdown().await;
}
