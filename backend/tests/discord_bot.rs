//! `DiscordBotTest` and `DiscordContextTest` of the Kotlin backend: the slash commands and sending, now with the whole planner
//! as `bnplanner::build` starts it with `discord.enabled`, the `discord` collection in MongoDB and a fake Discord.
//!
//! The commands are signed interactions sent to the planner's router, where JDA got them over the gateway. Differences that
//! come with that (see `src/discord/README.md`):
//! - Quick commands are answered right away instead of deferred first, with the same reply.
//! - Commands the planner doesn't have, or outside a server, are answered only to the user instead of ignored.
//! - A deleted channel is found out when posting to it (Discord answers "Unknown Channel"), not from JDA's cache.

mod common;
mod fake_discord;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use bnplanner::config::Config;
use bnplanner::discord::commands::planner_command;
use bnplanner::discord::embed::{AWT_GREEN, AWT_RED};
use bnplanner::discord::interactions::INTERACTIONS_PATH;
use bnplanner::discord::{
    DiscordApi, DiscordClient, Embed, EmbedColor, EmbedFooter, EmbedThumbnail, ModeIcons,
    RestDiscordClient,
};
use bnplanner::model::{Gamemode, Id};
use bnplanner::store::{DiscordEventListener, DiscordListenerStore};
use bnplanner::{App, TestHooks};
use common::TestDb;
use ed25519_dalek::{Signer, SigningKey};
use fake_discord::{Answer, FakeDiscord, Recorded};
use http_body_util::BodyExt;
use mongodb::bson::{Document, doc};
use serde_json::{Value, json};
use tower::ServiceExt;

const KEY: [u8; 32] = [7; 32];
const TOKEN: &str = "made-up-token";
const RED: u32 = AWT_RED;
const GREEN: u32 = AWT_GREEN;
/// The ADMINISTRATOR permission
const ADMIN: &str = "8";
/// Everything but administrator
const NOT_ADMIN: &str = "2251799813685239";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn listener(channel: &str, gamemode: Option<Gamemode>, confidential: bool) -> DiscordEventListener {
    DiscordEventListener {
        guild_id: "guild".into(),
        channel_id: channel.into(),
        gamemode,
        confidential,
    }
}

/// Answers posts to channels as Discord does: `gone` was deleted, `elsewhere` is in a server that removed the bot, `broken`
/// fails. Everything else is posted. The bot has the four gamemode emojis, with ids 11 to 14.
fn discord_answers(request: &Recorded) -> Answer {
    match request.path.as_str() {
        "/applications/@me" => Answer::ok(json!({ "id": "app-1" })),
        "/applications/app-1/emojis" => Answer::ok(json!({ "items": [
            { "id": "11", "name": "mode_osu" },
            { "id": "12", "name": "mode_taiko" },
            { "id": "13", "name": "mode_catch" },
            { "id": "14", "name": "mode_mania" }
        ] })),
        "/channels/gone/messages" => {
            Answer::status(404, json!({ "message": "Unknown Channel", "code": 10003 }))
        }
        "/channels/elsewhere/messages" => {
            Answer::status(403, json!({ "message": "Missing Access", "code": 50001 }))
        }
        "/channels/broken/messages" => Answer::status(
            500,
            json!({ "message": "500: Internal Server Error", "code": 0 }),
        ),
        _ => Answer::ok(json!({ "id": "message" })),
    }
}

/// The channels that got a message, in order
fn delivered(requests: &[Recorded]) -> Vec<String> {
    requests
        .iter()
        .filter_map(|request| {
            request
                .path
                .strip_prefix("/channels/")?
                .strip_suffix("/messages")
                .map(str::to_string)
        })
        .filter(|channel| !matches!(channel.as_str(), "gone" | "elsewhere" | "broken"))
        .collect()
}

/// The settings of the planner on this database
fn config_for(db: &TestDb) -> Config {
    let mut mongodb = common::test_mongo();
    mongodb.db = db.name().to_string();
    Config {
        mongodb,
        ..Default::default()
    }
}

/// The planner with Discord turned on, on its own database, posting to a fake Discord.
struct Bot {
    app: App,
    discord: FakeDiscord,
    db: TestDb,
}

impl Bot {
    async fn start() -> Self {
        Self::start_on(TestDb::new().await).await
    }

    async fn start_on(db: TestDb) -> Self {
        let discord = FakeDiscord::start(discord_answers).await;
        let mut config = config_for(&db);
        config.planner.developers = "2369776".into();
        config.discord.enabled = true;
        config.discord.token = TOKEN.into();
        config.discord.public_key = hex(SigningKey::from_bytes(&KEY).verifying_key().as_bytes());
        let hooks = TestHooks {
            discord_api_url: Some(discord.url.clone()),
            ..Default::default()
        };
        let app = bnplanner::build(&config, hooks).await.unwrap();
        // Starting looked up the gamemode emojis; the tests count what comes after
        let startup: Vec<String> = discord
            .requests()
            .iter()
            .map(|it| format!("{} {}", it.method, it.path))
            .collect();
        assert_eq!(
            startup,
            ["GET /applications/@me", "GET /applications/app-1/emojis"]
        );
        discord.clear();
        Self { app, discord, db }
    }

    fn store(&self) -> &Arc<DiscordListenerStore> {
        &self.app.discord.as_ref().expect("Discord is on").listeners
    }

    fn sender(&self) -> &Arc<RestDiscordClient> {
        &self.app.discord.as_ref().expect("Discord is on").sender
    }

    /// What the planner has in memory
    fn listeners(&self) -> Vec<DiscordEventListener> {
        self.store().listeners()
    }

    /// What is in MongoDB
    async fn stored(&self) -> Vec<DiscordEventListener> {
        DiscordListenerStore::load(&self.db.db)
            .await
            .unwrap()
            .listeners()
    }

    async fn create(&self, listener: DiscordEventListener) {
        self.store().create(listener).await.unwrap();
    }

    /// Like `TestMongo.clear()` after creating: the planner still knows the listeners, the database no longer
    async fn clear_database(&self) {
        self.db
            .db
            .collection::<Document>("discord")
            .delete_many(doc! {})
            .await
            .unwrap();
    }

    /// Sends a signed interaction to the planner, as Discord does
    async fn interaction(&self, body: &Value) -> (StatusCode, Value) {
        let body = body.to_string();
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .to_string();
        let signature = SigningKey::from_bytes(&KEY).sign(format!("{timestamp}{body}").as_bytes());
        let request = Request::post(INTERACTIONS_PATH)
            .header("content-type", "application/json")
            .header("x-signature-ed25519", hex(&signature.to_bytes()))
            .header("x-signature-timestamp", timestamp)
            .body(Body::from(body))
            .unwrap();
        let response = self.app.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// `/planner <subcommand> [gamemode]` in channel 1 of the server `guild`, by a member with these permissions
    async fn slash_command(
        &self,
        subcommand: &str,
        gamemode: Option<&str>,
        permissions: Option<&str>,
    ) -> (StatusCode, Value) {
        let options = match gamemode {
            Some(gamemode) => json!([{ "type": 3, "name": "gamemode", "value": gamemode }]),
            None => json!([]),
        };
        let mut member = json!({ "user": { "id": "42", "username": "someone" } });
        if let Some(permissions) = permissions {
            member["permissions"] = json!(permissions);
        }
        self.interaction(&json!({
            "type": 2,
            "id": "1234",
            "application_id": "app-1",
            "token": "interaction-token",
            "version": 1,
            "guild_id": "guild",
            "channel_id": "1",
            "channel": { "id": "1", "type": 0 },
            "member": member,
            "data": {
                "id": "cmd-1",
                "name": "planner",
                "type": 1,
                "options": [{ "type": 1, "name": subcommand, "options": options }]
            }
        }))
        .await
    }
}

/// The reply, as JDA's `sendMessageEmbeds` of an `EmbedBuilder` with a description and colour
fn assert_answer(answer: (StatusCode, Value), description: &str, color: u32) {
    assert_eq!(answer.0, StatusCode::OK);
    assert_eq!(
        answer.1,
        json!({ "type": 4, "data": { "embeds": [{ "description": description, "color": color }] } })
    );
}

// Register

#[tokio::test]
async fn should_register_a_channel_for_all_gamemodes() {
    let bot = Bot::start().await;
    let answer = bot.slash_command("register", None, Some(ADMIN)).await;

    assert_answer(
        answer,
        "**Registered listener at channel**\nGame mode: all modes",
        GREEN,
    );
    assert_eq!(bot.stored().await, vec![listener("1", None, false)]);
    assert_eq!(bot.listeners(), vec![listener("1", None, false)]);
}

#[tokio::test]
async fn should_register_a_channel_for_a_gamemode() {
    let bot = Bot::start().await;
    let answer = bot
        .slash_command("register", Some("Fruits"), Some(ADMIN))
        .await;

    assert_answer(
        answer,
        "**Registered listener at channel**\nGame mode: `catch`",
        GREEN,
    );
    assert_eq!(
        bot.stored().await,
        vec![listener("1", Some(Gamemode::Fruits), false)]
    );
}

#[tokio::test]
async fn should_change_the_gamemode_of_a_registered_channel() {
    let bot = Bot::start().await;
    bot.create(listener("2", None, false)).await;
    bot.create(listener("1", None, false)).await;
    let answer = bot
        .slash_command("register", Some("mania"), Some(ADMIN))
        .await;

    assert_answer(
        answer,
        "**Registered listener at channel**\nGame mode: `mania`",
        GREEN,
    );
    let mut stored = bot.stored().await;
    stored.sort_by(|a, b| a.channel_id.cmp(&b.channel_id));
    assert_eq!(
        stored,
        vec![
            listener("1", Some(Gamemode::Mania), false),
            listener("2", None, false)
        ]
    );
}

#[tokio::test]
async fn should_keep_a_confidential_channel_confidential_when_registering_it_again() {
    let bot = Bot::start().await;
    bot.create(listener("1", None, true)).await;
    let answer = bot.slash_command("register", None, Some(ADMIN)).await;

    assert_answer(
        answer,
        "**Registered listener at channel**\nGame mode: all modes",
        GREEN,
    );
    assert_eq!(bot.stored().await, vec![listener("1", None, true)]);
}

#[tokio::test]
async fn should_only_register_a_channel_as_administrator() {
    let bot = Bot::start().await;
    let description = "**You need to be an administrator to execute this command**";
    // Without the permission, and without permissions at all; a member is always there in a server
    assert_answer(
        bot.slash_command("register", None, Some(NOT_ADMIN)).await,
        description,
        RED,
    );
    assert_answer(
        bot.slash_command("register", None, None).await,
        description,
        RED,
    );

    assert_eq!(bot.stored().await, Vec::new());
}

const REGISTER_FAILED: &str = "**ERROR: Could not register listener!**\nPlease try again.\nIf this keeps occurring, contact Greaper";

#[tokio::test]
async fn should_tell_that_registering_failed() {
    // Known by the bot, but gone from the database. (Kotlin also tried an unacknowledged insert, which the Rust driver
    // doesn't have: a write that isn't acknowledged is an error, which tells the same.)
    let bot = Bot::start().await;
    bot.create(listener("1", None, false)).await;
    bot.clear_database().await;

    assert_answer(
        bot.slash_command("register", None, Some(ADMIN)).await,
        REGISTER_FAILED,
        RED,
    );
}

#[tokio::test]
async fn should_refuse_an_unknown_gamemode_right_away() {
    let bot = Bot::start().await;
    let answer = bot
        .slash_command("register", Some("catch"), Some(ADMIN))
        .await;

    assert_eq!(
        answer,
        (
            StatusCode::OK,
            json!({ "type": 4, "data": { "content": "Unknown game mode `catch`" } })
        )
    );
    assert_eq!(bot.stored().await, Vec::new());
}

// Remove

#[tokio::test]
async fn should_remove_a_channel() {
    let bot = Bot::start().await;
    bot.create(listener("1", None, false)).await;
    bot.create(listener("2", None, false)).await;
    let answer = bot.slash_command("remove", None, Some(ADMIN)).await;

    assert_answer(answer, "**Removed listener**", GREEN);
    assert_eq!(bot.stored().await, vec![listener("2", None, false)]);
    assert_eq!(bot.listeners(), vec![listener("2", None, false)]);
}

#[tokio::test]
async fn should_only_remove_a_channel_as_administrator() {
    let bot = Bot::start().await;
    bot.create(listener("1", None, false)).await;
    let description = "**You need to be an administrator to execute this command**";
    assert_answer(
        bot.slash_command("remove", None, Some(NOT_ADMIN)).await,
        description,
        RED,
    );
    assert_answer(
        bot.slash_command("remove", None, None).await,
        description,
        RED,
    );

    assert_eq!(bot.stored().await, vec![listener("1", None, false)]);
}

#[tokio::test]
async fn should_not_remove_a_channel_that_isnt_registered() {
    let bot = Bot::start().await;
    bot.create(listener("2", None, false)).await;

    assert_answer(
        bot.slash_command("remove", None, Some(ADMIN)).await,
        "**ERROR: Could not remove listener!**\nNothing is registered for this channel",
        RED,
    );
    assert_eq!(bot.stored().await, vec![listener("2", None, false)]);
}

#[tokio::test]
async fn should_tell_that_removing_failed() {
    let bot = Bot::start().await;
    bot.create(listener("1", None, false)).await;
    bot.clear_database().await;

    assert_answer(
        bot.slash_command("remove", None, Some(ADMIN)).await,
        "**ERROR: Could not remove listener!**\nPlease try again.\nIf this keeps occurring, contact Greaper",
        RED,
    );
}

// Other commands

#[tokio::test]
async fn should_ignore_other_commands() {
    // Over HTTP every interaction gets an answer: one only the user sees, changing nothing
    let bot = Bot::start().await;
    let ephemeral = |text: &str| json!({ "type": 4, "data": { "content": text, "flags": 64 } });

    let mut outside_a_server = json!({
        "type": 2, "application_id": "app-1", "token": "t", "channel_id": "1",
        "data": { "name": "planner", "options": [{ "type": 1, "name": "register" }] }
    });
    assert_eq!(
        bot.interaction(&outside_a_server).await.1,
        ephemeral("The planner's commands only work in a server")
    );
    outside_a_server["guild_id"] = json!("guild");
    outside_a_server["member"] = json!({ "permissions": ADMIN });
    outside_a_server["data"]["name"] = json!("other");
    assert_eq!(
        bot.interaction(&outside_a_server).await.1,
        ephemeral("Unknown command")
    );
    assert_eq!(
        bot.slash_command("other", None, Some(ADMIN)).await.1,
        ephemeral("Unknown command")
    );

    assert_eq!(bot.stored().await, Vec::new());
    assert!(bot.discord.requests().is_empty());
}

#[tokio::test]
async fn should_answer_discords_ping() {
    let bot = Bot::start().await;
    assert_eq!(
        bot.interaction(&json!({ "type": 1, "application_id": "app-1", "token": "t" }))
            .await,
        (StatusCode::OK, json!({ "type": 1 }))
    );
}

#[tokio::test]
async fn should_refuse_an_interaction_that_discord_did_not_sign() {
    let bot = Bot::start().await;
    let request = Request::post(INTERACTIONS_PATH)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "type": 1 }).to_string()))
        .unwrap();
    let response = bot.app.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[test]
fn should_add_the_commands_to_a_server() {
    // Registered once for the application now (`register-discord-commands`), see also tests/discord_commands.rs
    let command = planner_command();
    assert_eq!(command["name"], "planner");
    assert_eq!(
        command["description"],
        "All nomination planner slash commands"
    );
    let subcommands = command["options"].as_array().unwrap();
    let names: Vec<&str> = subcommands
        .iter()
        .map(|it| it["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["register", "remove"]);
    assert!(subcommands.iter().all(|it| it["type"] == 1));
    assert_eq!(
        subcommands[0]["description"],
        "Register a listener of bnplanner events"
    );
    assert_eq!(
        subcommands[1]["description"],
        "Remove a listener of bnplanner events"
    );

    let option = &subcommands[0]["options"][0];
    assert_eq!(option["name"], "gamemode");
    assert_eq!(option["description"], "The osu! game mode the event is for");
    assert_eq!(option["type"], 3);
    assert_eq!(option["required"], false);
    let choices: Vec<(&str, &str)> = option["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| (it["name"].as_str().unwrap(), it["value"].as_str().unwrap()))
        .collect();
    assert_eq!(
        choices,
        [
            ("osu", "osu"),
            ("taiko", "taiko"),
            ("catch", "fruits"),
            ("mania", "mania")
        ]
    );
}

#[tokio::test]
async fn should_log_in_using_the_configured_token() {
    // No logging in without a gateway: the token goes with every call
    let bot = Bot::start().await;
    bot.create(listener("1", None, false)).await;
    send(&bot, false, &[]).await;

    let requests = bot.discord.requests();
    assert!(!requests.is_empty());
    assert!(
        requests
            .iter()
            .all(|it| it.authorization.as_deref() == Some("Bot made-up-token"))
    );
}

// Sending events

/// Sends a message through the planner's Discord client and waits until it is posted; the channels that got it
async fn send(bot: &Bot, confidential: bool, gamemodes: &[Gamemode]) -> Vec<String> {
    send_with(
        bot,
        confidential,
        gamemodes,
        Embed::new(EmbedColor::Blue)
            .footer(EmbedFooter::osu())
            .thumbnail(EmbedThumbnail::new("https://a.ppy.sh/1"))
            .lines(["text"]),
    )
    .await
}

async fn send_with(
    bot: &Bot,
    confidential: bool,
    gamemodes: &[Gamemode],
    embed: Embed,
) -> Vec<String> {
    let before = bot.discord.requests().len();
    // A client of its own on the same channels, to wait for: the planner's keeps running
    let client = RestDiscordClient::start(
        DiscordApi::with_base_url(TOKEN, &bot.discord.url),
        bot.store().clone(),
        ModeIcons::text(),
    );
    client.send_embed(embed, confidential, gamemodes);
    client.shutdown().await;
    delivered(&bot.discord.requests()[before..])
}

async fn add_listeners(bot: &Bot) {
    for listener in [
        listener("all", None, false),
        listener("osu", Some(Gamemode::Osu), false),
        listener("mania", Some(Gamemode::Mania), false),
        listener("secret", None, true),
        listener("secret-osu", Some(Gamemode::Osu), true),
    ] {
        bot.create(listener).await;
    }
}

#[tokio::test]
async fn should_send_public_events_to_the_channels_of_the_gamemode() {
    let bot = Bot::start().await;
    add_listeners(&bot).await;

    assert_eq!(send(&bot, false, &[Gamemode::Osu]).await, ["all", "osu"]);
    assert_eq!(
        send(&bot, false, &[Gamemode::Mania, Gamemode::Osu]).await,
        ["all", "osu", "mania"]
    );
    assert_eq!(send(&bot, false, &[Gamemode::Fruits]).await, ["all"]);
    assert_eq!(send(&bot, false, &[]).await, ["all", "osu", "mania"]);
}

#[tokio::test]
async fn should_send_confidential_events_to_the_confidential_channels_of_any_gamemode() {
    let bot = Bot::start().await;
    add_listeners(&bot).await;

    assert_eq!(
        send(&bot, true, &[Gamemode::Mania]).await,
        ["secret", "secret-osu"]
    );
    assert_eq!(send(&bot, true, &[]).await, ["secret", "secret-osu"]);
}

#[tokio::test]
async fn should_send_an_event() {
    let bot = Bot::start().await;
    bot.create(listener("1", None, false)).await;

    send(&bot, false, &[]).await;
    assert_eq!(
        bot.discord.requests().last().unwrap().body,
        json!({ "embeds": [{
            "description": "text",
            "color": 3447003,
            "thumbnail": { "url": "https://a.ppy.sh/1" },
            "footer": { "text": "osu!" },
        }] })
    );
}

#[tokio::test]
async fn the_planner_sends_with_the_gamemode_emojis_of_the_bot() {
    let bot = Bot::start().await;
    assert_eq!(
        bot.sender().icons(),
        ModeIcons::with_ids(["11", "12", "13", "14"])
    );
}

#[tokio::test]
async fn should_remove_a_listener_of_a_channel_that_no_longer_exists() {
    let bot = Bot::start().await;
    bot.create(listener("gone", None, false)).await;
    bot.create(listener("2", None, false)).await;

    assert_eq!(send(&bot, false, &[]).await, ["2"]);
    assert_eq!(bot.listeners(), vec![listener("2", None, false)]);
    assert_eq!(bot.stored().await, vec![listener("2", None, false)]);
}

#[tokio::test]
async fn should_keep_a_listener_when_discord_doesnt_know_the_channel_right_now() {
    // A server that removed the bot, or a channel it may no longer post in: kept, the bot may be let back in
    let bot = Bot::start().await;
    bot.create(DiscordEventListener {
        guild_id: "unavailable".into(),
        channel_id: "elsewhere".into(),
        gamemode: None,
        confidential: false,
    })
    .await;

    assert_eq!(send(&bot, false, &[]).await, Vec::<String>::new());
    assert_eq!(bot.stored().await.len(), 1);
    assert_eq!(bot.listeners().len(), 1);
}

#[tokio::test]
async fn should_cut_off_a_description_that_is_too_long_for_discord() {
    let bot = Bot::start().await;
    bot.create(listener("1", None, false)).await;
    for text in ["a".repeat(5000), "b".repeat(4096)] {
        bot.sender()
            .send_embed(Embed::new(EmbedColor::Blue).lines([text]), false, &[]);
    }

    let descriptions: Vec<Value> = bot
        .discord
        .wait_for(2)
        .await
        .iter()
        .map(|it| it.body["embeds"][0]["description"].clone())
        .collect();
    assert_eq!(
        descriptions,
        [
            json!(format!("{}…", "a".repeat(4095))),
            json!("b".repeat(4096))
        ]
    );
}

#[tokio::test]
async fn should_continue_when_a_channel_fails() {
    let bot = Bot::start().await;
    bot.create(listener("broken", None, false)).await;
    bot.create(listener("2", None, false)).await;

    assert_eq!(send(&bot, false, &[]).await, ["2"]);
    assert_eq!(bot.listeners().len(), 2);
}

// DiscordContextTest: the planner's own messages go out

/// The seed's users and beatmaps, with these channels following instead of the seed's
async fn planner_with_channels(listeners: Vec<DiscordEventListener>) -> Bot {
    let db = TestDb::with_seed().await;
    let collection = db.db.collection::<Document>("discord");
    collection.delete_many(doc! {}).await.unwrap();
    let store = DiscordListenerStore::load(&db.db).await.unwrap();
    for listener in listeners {
        store.create(listener).await.unwrap();
    }
    Bot::start_on(db).await
}

#[tokio::test]
async fn should_send_messages_to_discord() {
    let bot = planner_with_channels(vec![
        listener("secret", None, true),
        listener("osu", Some(Gamemode::Osu), false),
    ])
    .await;

    let changes = &bot.app.services.beatmap_changes;
    assert!(
        changes
            .delete_beatmap(&Id::from("2"), &Id::from("101"))
            .await
            .unwrap()
    );
    let requests = bot.discord.wait_for(1).await;

    // Deleting is confidential: only the test server hears of it
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/channels/secret/messages");
    let embed = &requests[0].body["embeds"][0];
    assert_eq!(embed["color"], EmbedColor::Red.value());
    assert_eq!(embed["thumbnail"]["url"], "https://b.ppy.sh/thumb/101l.jpg");
    assert_eq!(
        embed["footer"],
        json!({ "text": "Editor", "icon_url": "https://a.ppy.sh/2" })
    );
    let description = embed["description"].as_str().unwrap();
    assert!(
        description.starts_with("🗑️ Deleted from the planner · added <t:"),
        "{description}"
    );
    // The beatmap, and its mapper with the bot's emoji of its gamemode
    assert!(
        description.ends_with(
            "\n**[Artist 101 - Pending With One](https://osu.ppy.sh/beatmapsets/101)**\nMapped by [Mapper Ten](https://osu.ppy.sh/users/10) <:mode_osu:11>"
        ),
        "{description}"
    );
}

#[tokio::test]
async fn a_changed_nominator_is_posted_to_the_channels_following_its_gamemode() {
    let bot = planner_with_channels(vec![
        listener("secret", None, true),
        listener("all", None, false),
        listener("osu", Some(Gamemode::Osu), false),
        listener("mania", Some(Gamemode::Mania), false),
    ])
    .await;

    bot.app
        .services
        .beatmap_changes
        .update_beatmap_nominator(
            &Id::from("2"),
            &Id::from("101"),
            Gamemode::Osu,
            &Id::from("0"),
            &Id::from("3"),
        )
        .await
        .unwrap();
    let requests = bot.discord.wait_for(2).await;

    assert_eq!(delivered(&requests), ["all", "osu"]);
    assert_eq!(requests[0].body, requests[1].body);
    let embed = &requests[0].body["embeds"][0];
    // Added is green
    assert_eq!(embed["color"], EmbedColor::Green.value());
    assert_eq!(embed["footer"]["text"], "Editor");
    let description = embed["description"].as_str().unwrap();
    assert!(
        description.starts_with("✅ Added [Admin](https://osu.ppy.sh/users/3) <:mode_osu:11>\n"),
        "{description}"
    );
}

#[tokio::test]
async fn a_command_changes_the_channels_the_planner_posts_to() {
    let bot = Bot::start().await;
    bot.slash_command("register", Some("osu"), Some(ADMIN))
        .await;
    bot.sender().send_embed(
        Embed::new(EmbedColor::Blue).lines(["osu"]),
        false,
        &[Gamemode::Osu],
    );
    assert_eq!(delivered(&bot.discord.wait_for(1).await), ["1"]);

    bot.slash_command("remove", None, Some(ADMIN)).await;
    send(&bot, false, &[Gamemode::Osu]).await;
    assert_eq!(bot.discord.requests().len(), 1);
}

#[tokio::test]
async fn should_handle_requests_and_errors_without_discord() {
    let db = TestDb::new().await;
    let config = config_for(&db);
    let app = bnplanner::build(&config, TestHooks::default())
        .await
        .unwrap();
    assert!(app.discord.is_none());

    // No interactions endpoint: it is a path like any unknown one, for someone not logged in
    let request = Request::post(INTERACTIONS_PATH)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "type": 1 }).to_string()))
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    assert_ne!(response.status(), StatusCode::OK);
}
