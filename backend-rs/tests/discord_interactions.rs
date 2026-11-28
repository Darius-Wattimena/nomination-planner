//! The slash commands Discord sends over HTTP: the signature, PING, each command as a call of `DiscordCommands`, and
//! deferred answers. The replies are those of Kotlin's `DiscordBotHandler`.

mod fake_discord;

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use bnplanner::discord::interactions::{
    self, Channel, Command, DiscordCommands, INTERACTIONS_PATH, Interactions, RegisterOutcome,
    RemoveOutcome,
};
use bnplanner::discord::{DiscordApi, Gamemode};
use ed25519_dalek::{Signer, SigningKey};
use fake_discord::{Answer, FakeDiscord};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const KEY: [u8; 32] = [7; 32];
const OTHER_KEY: [u8; 32] = [8; 32];

/// Records the commands it gets and answers with the outcomes it was given, after `delay`.
struct FakeCommands {
    calls: Mutex<Vec<Command>>,
    register: RegisterOutcome,
    remove: RemoveOutcome,
    delay: Duration,
}

impl FakeCommands {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            register: RegisterOutcome::Registered,
            remove: RemoveOutcome::Removed,
            delay: Duration::ZERO,
        }
    }

    fn calls(&self) -> Vec<Command> {
        self.calls.lock().unwrap().clone()
    }
}

impl DiscordCommands for FakeCommands {
    async fn register(&self, channel: Channel, gamemode: Option<Gamemode>) -> RegisterOutcome {
        tokio::time::sleep(self.delay).await;
        self.calls
            .lock()
            .unwrap()
            .push(Command::Register { channel, gamemode });
        self.register
    }

    async fn remove(&self, channel: Channel) -> RemoveOutcome {
        tokio::time::sleep(self.delay).await;
        self.calls.lock().unwrap().push(Command::Remove { channel });
        self.remove
    }
}

fn app(commands: Arc<FakeCommands>, api_url: &str) -> Router {
    let public_key = SigningKey::from_bytes(&KEY).verifying_key();
    interactions::router(Interactions::new(
        commands,
        public_key,
        DiscordApi::with_base_url("test-token", api_url),
    ))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn signed_request(
    key: &[u8; 32],
    timestamp: u64,
    signed_body: &str,
    sent_body: &str,
) -> Request<Body> {
    let timestamp = timestamp.to_string();
    let signature =
        SigningKey::from_bytes(key).sign(format!("{timestamp}{signed_body}").as_bytes());
    Request::post(INTERACTIONS_PATH)
        .header("content-type", "application/json")
        .header("x-signature-ed25519", hex(&signature.to_bytes()))
        .header("x-signature-timestamp", timestamp)
        .body(Body::from(sent_body.to_string()))
        .unwrap()
}

fn signed(body: &Value) -> Request<Body> {
    let body = body.to_string();
    signed_request(&KEY, now(), &body, &body)
}

async fn call(app: Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const ADMIN: &str = "8";
/// Everything but administrator
const NOT_ADMIN: &str = "2251799813685239";

fn planner_command(subcommand: &str, options: Value, permissions: &str) -> Value {
    json!({
        "type": 2,
        "id": "1234",
        "application_id": "app-1",
        "token": "interaction-token",
        "version": 1,
        "guild_id": "guild-1",
        "channel_id": "channel-1",
        "channel": { "id": "channel-1", "type": 0 },
        "member": { "permissions": permissions, "user": { "id": "42", "username": "someone" } },
        "data": {
            "id": "cmd-1",
            "name": "planner",
            "type": 1,
            "options": [{ "type": 1, "name": subcommand, "options": options }]
        }
    })
}

fn channel() -> Channel {
    Channel {
        guild_id: "guild-1".into(),
        channel_id: "channel-1".into(),
    }
}

fn embed_answer(description: &str, color: u32) -> Value {
    json!({ "type": 4, "data": { "embeds": [{ "description": description, "color": color }] } })
}

const RED: u32 = 0xFF0000;
const GREEN: u32 = 0x00FF00;

async fn unused_discord() -> FakeDiscord {
    FakeDiscord::start(|_| Answer::status(500, json!({}))).await
}

#[tokio::test]
async fn ping_with_a_valid_signature_gets_pong() {
    let discord = unused_discord().await;
    let (status, body) = call(
        app(Arc::new(FakeCommands::new()), &discord.url),
        signed(&json!({ "type": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "type": 1 }));
}

#[tokio::test]
async fn a_signature_of_another_key_is_refused() {
    let discord = unused_discord().await;
    let body = json!({ "type": 1 }).to_string();
    let (status, _) = call(
        app(Arc::new(FakeCommands::new()), &discord.url),
        signed_request(&OTHER_KEY, now(), &body, &body),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_changed_body_is_refused() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let signed_body = planner_command("remove", json!([]), NOT_ADMIN).to_string();
    let sent_body = planner_command("remove", json!([]), ADMIN).to_string();
    let (status, _) = call(
        app(commands.clone(), &discord.url),
        signed_request(&KEY, now(), &signed_body, &sent_body),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(commands.calls().is_empty());
}

#[tokio::test]
async fn an_old_timestamp_is_refused() {
    let discord = unused_discord().await;
    let body = json!({ "type": 1 }).to_string();
    let (status, _) = call(
        app(Arc::new(FakeCommands::new()), &discord.url),
        signed_request(&KEY, now() - 10 * 60, &body, &body),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_call_without_signature_is_refused() {
    let discord = unused_discord().await;
    let request = Request::post(INTERACTIONS_PATH)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "type": 1 }).to_string()))
        .unwrap();
    let (status, _) = call(app(Arc::new(FakeCommands::new()), &discord.url), request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_signed_body_that_is_not_an_interaction_is_a_bad_request() {
    let discord = unused_discord().await;
    let (status, _) = call(
        app(Arc::new(FakeCommands::new()), &discord.url),
        signed_request(&KEY, now(), "not json", "not json"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn register_with_a_gamemode_registers_the_channel_for_it() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let interaction = planner_command(
        "register",
        json!([{ "type": 3, "name": "gamemode", "value": "fruits" }]),
        ADMIN,
    );
    let (status, body) = call(app(commands.clone(), &discord.url), signed(&interaction)).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        commands.calls(),
        vec![Command::Register {
            channel: channel(),
            gamemode: Some(Gamemode::Fruits)
        }]
    );
    assert_eq!(
        body,
        embed_answer(
            "**Registered listener at channel**\nGame mode: `catch`",
            GREEN
        )
    );
}

#[tokio::test]
async fn register_without_a_gamemode_registers_the_channel_for_all() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let (_, body) = call(
        app(commands.clone(), &discord.url),
        signed(&planner_command("register", json!([]), ADMIN)),
    )
    .await;

    assert_eq!(
        commands.calls(),
        vec![Command::Register {
            channel: channel(),
            gamemode: None
        }]
    );
    assert_eq!(
        body,
        embed_answer(
            "**Registered listener at channel**\nGame mode: all modes",
            GREEN
        )
    );
}

#[tokio::test]
async fn register_that_fails_says_so() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands {
        register: RegisterOutcome::Failed,
        ..FakeCommands::new()
    });
    let (_, body) = call(
        app(commands, &discord.url),
        signed(&planner_command("register", json!([]), ADMIN)),
    )
    .await;
    assert_eq!(
        body,
        embed_answer(
            "**ERROR: Could not register listener!**\nPlease try again.\nIf this keeps occurring, contact Greaper",
            RED
        )
    );
}

#[tokio::test]
async fn register_with_an_unknown_gamemode_answers_without_registering() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let interaction = planner_command(
        "register",
        json!([{ "type": 3, "name": "gamemode", "value": "catch" }]),
        ADMIN,
    );
    let (_, body) = call(app(commands.clone(), &discord.url), signed(&interaction)).await;

    assert!(commands.calls().is_empty());
    assert_eq!(
        body,
        json!({ "type": 4, "data": { "content": "Unknown game mode `catch`" } })
    );
}

#[tokio::test]
async fn register_needs_an_administrator() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let (_, body) = call(
        app(commands.clone(), &discord.url),
        signed(&planner_command("register", json!([]), NOT_ADMIN)),
    )
    .await;

    assert!(commands.calls().is_empty());
    assert_eq!(
        body,
        embed_answer(
            "**You need to be an administrator to execute this command**",
            RED
        )
    );
}

#[tokio::test]
async fn remove_removes_the_channel() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let (_, body) = call(
        app(commands.clone(), &discord.url),
        signed(&planner_command("remove", json!([]), ADMIN)),
    )
    .await;

    assert_eq!(
        commands.calls(),
        vec![Command::Remove { channel: channel() }]
    );
    assert_eq!(body, embed_answer("**Removed listener**", GREEN));
}

#[tokio::test]
async fn remove_of_a_channel_without_listener_says_so() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands {
        remove: RemoveOutcome::NothingRegistered,
        ..FakeCommands::new()
    });
    let (_, body) = call(
        app(commands, &discord.url),
        signed(&planner_command("remove", json!([]), ADMIN)),
    )
    .await;
    assert_eq!(
        body,
        embed_answer(
            "**ERROR: Could not remove listener!**\nNothing is registered for this channel",
            RED
        )
    );
}

#[tokio::test]
async fn remove_that_fails_says_so() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands {
        remove: RemoveOutcome::Failed,
        ..FakeCommands::new()
    });
    let (_, body) = call(
        app(commands, &discord.url),
        signed(&planner_command("remove", json!([]), ADMIN)),
    )
    .await;
    assert_eq!(
        body,
        embed_answer(
            "**ERROR: Could not remove listener!**\nPlease try again.\nIf this keeps occurring, contact Greaper",
            RED
        )
    );
}

#[tokio::test]
async fn remove_needs_an_administrator() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let (_, body) = call(
        app(commands.clone(), &discord.url),
        signed(&planner_command("remove", json!([]), NOT_ADMIN)),
    )
    .await;

    assert!(commands.calls().is_empty());
    assert_eq!(
        body,
        embed_answer(
            "**You need to be an administrator to execute this command**",
            RED
        )
    );
}

#[tokio::test]
async fn a_command_outside_a_server_only_answers_the_user() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let mut interaction = planner_command("remove", json!([]), ADMIN);
    let object = interaction.as_object_mut().unwrap();
    object.remove("guild_id");
    object.remove("member");
    object.insert("user".into(), json!({ "id": "42" }));

    let (_, body) = call(app(commands.clone(), &discord.url), signed(&interaction)).await;

    assert!(commands.calls().is_empty());
    assert_eq!(body["type"], 4);
    assert_eq!(body["data"]["flags"], 64);
}

#[tokio::test]
async fn a_slow_command_is_deferred_and_its_reply_sent_afterwards() {
    let discord = FakeDiscord::start(|_| Answer::ok(json!({ "id": "message-1" }))).await;
    let commands = Arc::new(FakeCommands {
        delay: Duration::from_millis(300),
        ..FakeCommands::new()
    });
    let public_key = SigningKey::from_bytes(&KEY).verifying_key();
    let app = interactions::router(
        Interactions::new(
            commands.clone(),
            public_key,
            DiscordApi::with_base_url("test-token", &discord.url),
        )
        .defer_after(Duration::from_millis(50)),
    );

    let (status, body) = call(app, signed(&planner_command("remove", json!([]), ADMIN))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "type": 5 }));
    assert!(commands.calls().is_empty(), "still running when deferred");

    let requests = discord.wait_for(1).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "PATCH");
    assert_eq!(
        requests[0].path,
        "/webhooks/app-1/interaction-token/messages/@original"
    );
    assert_eq!(
        requests[0].body,
        json!({ "embeds": [{ "description": "**Removed listener**", "color": GREEN }] })
    );
    assert_eq!(
        commands.calls(),
        vec![Command::Remove { channel: channel() }]
    );
}

#[tokio::test]
async fn a_quick_command_is_answered_right_away_without_the_webhook() {
    let discord = unused_discord().await;
    let commands = Arc::new(FakeCommands::new());
    let (_, body) = call(
        app(commands, &discord.url),
        signed(&planner_command("remove", json!([]), ADMIN)),
    )
    .await;
    assert_eq!(body["type"], 4);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(discord.requests().is_empty());
}

#[test]
fn the_public_key_is_read_from_hex() {
    let key = SigningKey::from_bytes(&KEY).verifying_key();
    assert_eq!(
        interactions::parse_public_key(&hex(key.as_bytes())),
        Ok(key)
    );
    assert!(interactions::parse_public_key("abc").is_err());
    assert!(interactions::parse_public_key(&"zz".repeat(32)).is_err());
}
