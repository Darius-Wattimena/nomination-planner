//! Registering the slash commands: the same command JDA registered, and the calls to Discord's API, uploading the gamemode
//! emojis the bot doesn't have yet.

mod fake_discord;

use bnplanner::discord::DiscordApi;
use bnplanner::discord::commands::{Registered, planner_command, register_commands};
use bnplanner::discord::emojis::{EMOJI_IMAGES, base64};
use fake_discord::{Answer, FakeDiscord};
use serde_json::{Map, Value, json};

// What JDA 6.7's `SlashCommandData.toData()` gives for Kotlin's `DiscordBotHandler.command()`, printed by running JDA itself
const JDA_COMMAND: &str = r#"{"name_localizations":{},"nsfw":false,"name":"planner","options":[{"name_localizations":{},"name":"register","options":[{"name_localizations":{},"autocomplete":false,"name":"gamemode","description":"The osu! game mode the event is for","description_localizations":{},"type":3,"choices":[{"name_localizations":{},"name":"osu","value":"osu"},{"name_localizations":{},"name":"taiko","value":"taiko"},{"name_localizations":{},"name":"catch","value":"fruits"},{"name_localizations":{},"name":"mania","value":"mania"}],"required":false}],"description":"Register a listener of bnplanner events","description_localizations":{},"type":1},{"name_localizations":{},"name":"remove","options":[],"description":"Remove a listener of bnplanner events","description_localizations":{},"type":1}],"description":"All nomination planner slash commands","description_localizations":{},"contexts":["0","1"],"default_member_permissions":null,"type":1,"integration_types":["0"]}"#;

/// Leaves out what is the same as Discord's default (empty, false or null) and where the command is offered, which
/// differs on purpose.
fn meaning(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| *key != "contexts" && *key != "integration_types")
                .filter(|(_, value)| !is_default(value))
                .map(|(key, value)| (key.clone(), meaning(value)))
                .collect::<Map<_, _>>(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(meaning).collect()),
        other => other.clone(),
    }
}

fn is_default(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Object(map) => map.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

#[test]
fn the_command_is_the_one_jda_registered() {
    let jda: Value = serde_json::from_str(JDA_COMMAND).unwrap();
    assert_eq!(meaning(&planner_command()), meaning(&jda));
}

#[test]
fn the_command_is_only_offered_in_servers() {
    // JDA registered it in each server, where it can't be used elsewhere; a global command needs to say so
    assert_eq!(planner_command()["contexts"], json!([0]));
}

#[tokio::test]
async fn registering_replaces_the_global_commands_removes_jdas_copies_and_uploads_missing_emojis() {
    let discord =
        FakeDiscord::start(
            |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/applications/@me") => {
                    Answer::ok(json!({ "id": "app-1", "name": "planner" }))
                }
                ("PUT", "/applications/app-1/commands") => Answer::ok(json!([{ "id": "cmd-1" }])),
                ("GET", "/users/@me/guilds?limit=200") => {
                    Answer::ok(json!([{ "id": "guild-1" }, { "id": "guild-2" }]))
                }
                ("GET", "/applications/app-1/guilds/guild-1/commands") => {
                    Answer::ok(json!([{ "id": "old", "name": "planner" }]))
                }
                ("GET", "/applications/app-1/guilds/guild-2/commands") => Answer::ok(json!([])),
                ("PUT", "/applications/app-1/guilds/guild-1/commands") => Answer::ok(json!([])),
                // The bot has the osu! and mania emojis already
                ("GET", "/applications/app-1/emojis") => Answer::ok(json!({ "items": [
                    { "id": "1", "name": "mode_osu" },
                    { "id": "4", "name": "mode_mania" }
                ] })),
                ("POST", "/applications/app-1/emojis") => {
                    Answer::status(201, json!({ "id": "new", "name": request.body["name"] }))
                }
                _ => Answer::status(404, json!({ "message": "404: Not Found", "code": 0 })),
            },
        )
        .await;

    let registered = register_commands(&DiscordApi::with_base_url("test-token", &discord.url))
        .await
        .unwrap();

    assert_eq!(
        registered,
        Registered {
            application_id: "app-1".into(),
            cleared_guilds: vec!["guild-1".into()],
            uploaded_emojis: vec!["mode_taiko", "mode_catch"],
        }
    );
    let calls: Vec<(String, String, Value)> = discord
        .requests()
        .into_iter()
        .map(|request| (request.method, request.path, request.body))
        .collect();
    let call = |method: &str, path: &str, body: Value| (method.to_string(), path.to_string(), body);
    assert_eq!(
        calls,
        vec![
            call("GET", "/applications/@me", Value::Null),
            call(
                "PUT",
                "/applications/app-1/commands",
                json!([planner_command()])
            ),
            call("GET", "/users/@me/guilds?limit=200", Value::Null),
            call(
                "GET",
                "/applications/app-1/guilds/guild-1/commands",
                Value::Null
            ),
            call(
                "PUT",
                "/applications/app-1/guilds/guild-1/commands",
                json!([])
            ),
            call(
                "GET",
                "/applications/app-1/guilds/guild-2/commands",
                Value::Null
            ),
            call("GET", "/applications/app-1/emojis", Value::Null),
            call(
                "POST",
                "/applications/app-1/emojis",
                json!({ "name": "mode_taiko", "image": format!("data:image/png;base64,{}", base64(EMOJI_IMAGES[1].1)) })
            ),
            call(
                "POST",
                "/applications/app-1/emojis",
                json!({ "name": "mode_catch", "image": format!("data:image/png;base64,{}", base64(EMOJI_IMAGES[2].1)) })
            ),
        ]
    );
}

#[tokio::test]
async fn registering_again_leaves_the_emojis_the_bot_has() {
    let discord =
        FakeDiscord::start(
            |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/applications/@me") => Answer::ok(json!({ "id": "app-1" })),
                ("GET", "/users/@me/guilds?limit=200") => Answer::ok(json!([])),
                ("GET", "/applications/app-1/emojis") => Answer::ok(json!({ "items": [
            { "id": "1", "name": "mode_osu" },
            { "id": "2", "name": "mode_taiko" },
            { "id": "3", "name": "mode_catch" },
            { "id": "4", "name": "mode_mania" }
        ] })),
                ("PUT", _) => Answer::ok(json!([])),
                _ => Answer::status(404, json!({ "message": "404: Not Found", "code": 0 })),
            },
        )
        .await;

    let registered = register_commands(&DiscordApi::with_base_url("test-token", &discord.url))
        .await
        .unwrap();

    assert!(registered.uploaded_emojis.is_empty());
    assert!(discord.requests().iter().all(|it| it.method != "POST"));
}

#[tokio::test]
async fn a_refused_token_is_an_error() {
    let discord = FakeDiscord::start(|_| {
        Answer::status(401, json!({ "message": "401: Unauthorized", "code": 0 }))
    })
    .await;
    let error = register_commands(&DiscordApi::with_base_url("wrong", &discord.url))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("401"), "{error}");
}
