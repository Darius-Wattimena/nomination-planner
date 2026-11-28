//! Posting the planner's messages: the embeds as JDA sent them, which channels get which message (Kotlin's
//! `DiscordBotClient.send`), and sending against a fake Discord with its rate limit and errors.

mod fake_discord;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bnplanner::discord::embed::{AWT_GREEN, AWT_RED};
use bnplanner::discord::{
    DiscordApi, DiscordClient, DiscordListeners, Editor, Embed, EmbedColor, EmbedFooter,
    EmbedThumbnail, Gamemode, Listener, NoDiscord, RestDiscordClient,
};
use fake_discord::{Answer, FakeDiscord};
use serde_json::{Value, json};

// What JDA 6.7's `MessageEmbed.toData()` gives for the same embeds, printed by running JDA itself
const JDA_BEATMAP_UPDATE: &str = r#"{"thumbnail":{"url":"https://b.ppy.sh/thumb/123l.jpg"},"color":3066993,"footer":{"icon_url":"https://a.ppy.sh/2369776","text":"Greaper"},"description":"Nominated **Artist - Title**"}"#;
const JDA_ERROR: &str = r#"{"color":15158332,"footer":{"text":""},"description":"error"}"#;
const JDA_RED_REPLY: &str = r#"{"color":16711680,"description":"x"}"#;
const JDA_GREEN_REPLY: &str = r#"{"color":65280,"description":"x"}"#;

fn json_of(embed: &Embed) -> Value {
    serde_json::to_value(embed).unwrap()
}

fn jda(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn a_beatmap_update_is_the_embed_jda_sent() {
    let embed = Embed::new(
        "Nominated **Artist - Title**",
        EmbedColor::Green,
        EmbedThumbnail::beatmap(123),
        EmbedFooter::editor(Some(Editor {
            username: "Greaper",
            osu_id: 2369776,
        })),
    );
    assert_eq!(json_of(&embed), jda(JDA_BEATMAP_UPDATE));
}

#[test]
fn an_embed_without_thumbnail_and_with_an_empty_footer_is_the_embed_jda_sent() {
    // As DefaultExceptionHandler sends errors
    let embed = Embed::new(
        "error",
        EmbedColor::Red,
        EmbedThumbnail::new(""),
        EmbedFooter::new(""),
    );
    assert_eq!(json_of(&embed), jda(JDA_ERROR));
}

#[test]
fn a_change_by_the_planner_itself_has_an_empty_footer() {
    assert_eq!(EmbedFooter::editor(None), EmbedFooter::new(""));
}

#[test]
fn command_replies_are_the_embeds_jda_sent() {
    assert_eq!(json_of(&Embed::reply("x", AWT_RED)), jda(JDA_RED_REPLY));
    assert_eq!(json_of(&Embed::reply("x", AWT_GREEN)), jda(JDA_GREEN_REPLY));
}

#[test]
fn a_long_description_is_cut_off_at_discords_limit() {
    let embed = Embed::new(
        &"a".repeat(5000),
        EmbedColor::Blue,
        EmbedThumbnail::new(""),
        EmbedFooter::new(""),
    );
    assert_eq!(embed.description.chars().count(), 4096);
    assert!(embed.description.ends_with('…'));
}

fn listener(channel_id: &str, gamemode: Option<Gamemode>, confidential: bool) -> Listener {
    Listener {
        guild_id: "guild-1".into(),
        channel_id: channel_id.into(),
        gamemode,
        confidential,
    }
}

#[test]
fn a_channel_of_all_modes_gets_every_public_message() {
    let all = listener("c", None, false);
    assert!(all.receives(false, &[]));
    assert!(all.receives(false, &[Gamemode::Osu]));
    assert!(all.receives(false, &[Gamemode::Taiko, Gamemode::Mania]));
    assert!(!all.receives(true, &[]));
}

#[test]
fn a_channel_of_one_mode_gets_its_mode_and_messages_of_no_mode() {
    let taiko = listener("c", Some(Gamemode::Taiko), false);
    assert!(taiko.receives(false, &[Gamemode::Taiko]));
    assert!(taiko.receives(false, &[Gamemode::Osu, Gamemode::Taiko]));
    assert!(taiko.receives(false, &[]));
    assert!(!taiko.receives(false, &[Gamemode::Osu]));
    assert!(!taiko.receives(true, &[Gamemode::Taiko]));
}

#[test]
fn a_confidential_channel_gets_only_confidential_messages() {
    let confidential = listener("c", None, true);
    assert!(confidential.receives(true, &[]));
    assert!(confidential.receives(true, &[Gamemode::Osu]));
    assert!(!confidential.receives(false, &[]));
    assert!(!confidential.receives(false, &[Gamemode::Osu]));
}

#[test]
fn no_discord_sends_nothing() {
    NoDiscord.send(
        "x",
        EmbedColor::Blue,
        EmbedThumbnail::new(""),
        EmbedFooter::new(""),
        false,
        &[],
    );
}

#[derive(Clone, Default)]
struct FakeListeners {
    listeners: Arc<Mutex<Vec<Listener>>>,
    removed: Arc<Mutex<Vec<Listener>>>,
}

impl FakeListeners {
    fn of(listeners: Vec<Listener>) -> Self {
        Self {
            listeners: Arc::new(Mutex::new(listeners)),
            removed: Arc::default(),
        }
    }

    fn removed(&self) -> Vec<Listener> {
        self.removed.lock().unwrap().clone()
    }
}

impl DiscordListeners for FakeListeners {
    async fn listeners(&self) -> Vec<Listener> {
        self.listeners.lock().unwrap().clone()
    }

    async fn remove(&self, listener: &Listener) {
        self.listeners
            .lock()
            .unwrap()
            .retain(|other| other != listener);
        self.removed.lock().unwrap().push(listener.clone());
    }
}

fn message(description: &str) -> Value {
    json!({ "embeds": [{ "description": description, "color": EmbedColor::Blue.value(), "footer": { "text": "" } }] })
}

fn send(client: &RestDiscordClient, description: &str, confidential: bool, gamemodes: &[Gamemode]) {
    client.send(
        description,
        EmbedColor::Blue,
        EmbedThumbnail::new(""),
        EmbedFooter::new(""),
        confidential,
        gamemodes,
    );
}

#[tokio::test]
async fn messages_are_posted_to_the_channels_that_follow_them() {
    let discord = FakeDiscord::start(|_| Answer::ok(json!({ "id": "m" }))).await;
    let listeners = FakeListeners::of(vec![
        listener("osu", Some(Gamemode::Osu), false),
        listener("all", None, false),
        listener("taiko", Some(Gamemode::Taiko), false),
        listener("test-server", None, true),
    ]);
    let client = RestDiscordClient::start(
        DiscordApi::with_base_url("test-token", &discord.url),
        listeners,
    );

    send(&client, "an osu! beatmap", false, &[Gamemode::Osu]);
    send(&client, "an error", true, &[]);
    client.shutdown().await;

    let requests = discord.requests();
    let posted: Vec<(&str, &str, &Value)> = requests
        .iter()
        .map(|request| {
            (
                request.method.as_str(),
                request.path.as_str(),
                &request.body,
            )
        })
        .collect();
    assert_eq!(
        posted,
        vec![
            (
                "POST",
                "/channels/osu/messages",
                &message("an osu! beatmap")
            ),
            (
                "POST",
                "/channels/all/messages",
                &message("an osu! beatmap")
            ),
            (
                "POST",
                "/channels/test-server/messages",
                &message("an error")
            ),
        ]
    );
    assert!(
        requests
            .iter()
            .all(|request| request.authorization.as_deref() == Some("Bot test-token"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_does_not_wait_for_discord() {
    // Discord takes 200 ms for each message, the caller doesn't notice
    let discord = FakeDiscord::start(|_| {
        std::thread::sleep(Duration::from_millis(200));
        Answer::ok(json!({}))
    })
    .await;
    let client = RestDiscordClient::start(
        DiscordApi::with_base_url("test-token", &discord.url),
        FakeListeners::of(vec![listener("all", None, false)]),
    );

    let started = std::time::Instant::now();
    for _ in 0..5 {
        send(&client, "x", false, &[]);
    }
    assert!(started.elapsed() < Duration::from_millis(100));
    client.shutdown().await;
    assert_eq!(discord.requests().len(), 5);
}

#[tokio::test]
async fn a_429_is_waited_out_and_tried_again() {
    let counter = AtomicUsize::new(0);
    let discord = FakeDiscord::start(move |_| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Answer::status(
                429,
                json!({ "message": "You are being rate limited.", "retry_after": 0.3, "global": false }),
            )
            .header("retry-after", "1")
            .header("x-ratelimit-scope", "user")
        } else {
            Answer::ok(json!({ "id": "m" }))
        }
    })
    .await;
    let client = RestDiscordClient::start(
        DiscordApi::with_base_url("test-token", &discord.url),
        FakeListeners::of(vec![listener("all", None, false)]),
    );

    send(&client, "x", false, &[]);
    client.shutdown().await;

    let requests = discord.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, requests[1].body);
    let waited = requests[1].at - requests[0].at;
    assert!(
        waited >= Duration::from_millis(300),
        "waited {waited:?}, the body's retry_after wins over the rounded header"
    );
}

#[tokio::test]
async fn an_empty_bucket_makes_the_next_call_wait() {
    let discord = FakeDiscord::start(|_| {
        Answer::ok(json!({ "id": "m" }))
            .header("x-ratelimit-limit", "5")
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset-after", "0.3")
            .header("x-ratelimit-bucket", "abcd")
    })
    .await;
    let client = RestDiscordClient::start(
        DiscordApi::with_base_url("test-token", &discord.url),
        FakeListeners::of(vec![listener("all", None, false)]),
    );

    send(&client, "first", false, &[]);
    send(&client, "second", false, &[]);
    client.shutdown().await;

    let requests = discord.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].at - requests[0].at >= Duration::from_millis(300));
}

#[tokio::test]
async fn a_deleted_channel_stops_following() {
    let discord = FakeDiscord::start(|request| match request.path.as_str() {
        "/channels/deleted/messages" => {
            Answer::status(404, json!({ "message": "Unknown Channel", "code": 10003 }))
        }
        "/channels/no-access/messages" => {
            Answer::status(403, json!({ "message": "Missing Access", "code": 50001 }))
        }
        _ => Answer::ok(json!({ "id": "m" })),
    })
    .await;
    let listeners = FakeListeners::of(vec![
        listener("deleted", None, false),
        listener("no-access", None, false),
        listener("fine", None, false),
    ]);
    let client = RestDiscordClient::start(
        DiscordApi::with_base_url("test-token", &discord.url),
        listeners.clone(),
    );

    send(&client, "x", false, &[]);
    client.shutdown().await;

    // A channel the bot can't reach is kept: the bot may be let back in, as JDA's client kept it too
    assert_eq!(listeners.removed(), vec![listener("deleted", None, false)]);
    assert_eq!(discord.requests().len(), 3);
}

#[tokio::test]
async fn a_failure_is_logged_and_the_next_message_still_sent() {
    let counter = AtomicUsize::new(0);
    let discord = FakeDiscord::start(move |_| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Answer::status(
                500,
                json!({ "message": "Internal Server Error", "code": 0 }),
            )
        } else {
            Answer::ok(json!({ "id": "m" }))
        }
    })
    .await;
    let client = RestDiscordClient::start(
        DiscordApi::with_base_url("test-token", &discord.url),
        FakeListeners::of(vec![listener("all", None, false)]),
    );

    send(&client, "first", false, &[]);
    send(&client, "second", false, &[]);
    client.shutdown().await;

    let requests = discord.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].body, message("second"));
}

#[tokio::test]
async fn discord_out_of_reach_is_logged_without_crashing() {
    // Nothing listens on this port
    let port = {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().port()
    };
    let client = RestDiscordClient::start(
        DiscordApi::with_base_url("test-token", &format!("http://127.0.0.1:{port}")),
        FakeListeners::of(vec![listener("all", None, false)]),
    );
    send(&client, "x", false, &[]);
    client.shutdown().await;
}
