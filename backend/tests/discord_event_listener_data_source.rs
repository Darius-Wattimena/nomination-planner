//! `DiscordEventListenerDataSourceTest` of the Kotlin backend, for [`DiscordListenerStore`]

mod common;

use bnplanner::model::Gamemode;
use bnplanner::store::{DiscordEventListener, DiscordListenerStore, ReplaceResult};
use common::TestDb;
use common::seed::{insert_json, parse, stored_documents};
use mongodb::bson::Bson;

fn listener(
    guild: &str,
    channel: &str,
    gamemode: Option<Gamemode>,
    confidential: bool,
) -> DiscordEventListener {
    DiscordEventListener {
        guild_id: guild.to_owned(),
        channel_id: channel.to_owned(),
        gamemode,
        confidential,
    }
}

fn osu() -> DiscordEventListener {
    listener("guild", "1", Some(Gamemode::Osu), false)
}

fn all() -> DiscordEventListener {
    listener("guild", "2", None, true)
}

fn other() -> DiscordEventListener {
    listener("other", "3", None, false)
}

async fn source(test: &TestDb) -> DiscordListenerStore {
    DiscordListenerStore::load(&test.db).await.unwrap()
}

async fn with_three(test: &TestDb) -> DiscordListenerStore {
    let source = source(test).await;
    for listener in [osu(), all(), other()] {
        source.create(listener).await.unwrap();
    }
    source
}

#[tokio::test]
async fn should_store_a_listener_in_the_expected_document_shape() {
    let test = TestDb::new().await;
    source(&test).await.create(osu()).await.unwrap();
    source(&test).await.create(all()).await.unwrap();

    let mut stored = stored_documents(&test.db, "discord").await;
    assert!(
        stored
            .iter()
            .all(|it| matches!(it.get("_id"), Some(Bson::ObjectId(_))))
    );
    assert!(
        stored
            .iter()
            .all(|it| it.keys().next().map(String::as_str) == Some("_id"))
    );
    for document in &mut stored {
        document.remove("_id");
    }
    assert_eq!(
        stored,
        vec![
            parse(
                r#"{"guildId": "guild", "channelId": "1", "gamemode": "osu", "confidential": false}"#
            ),
            parse(
                r#"{"guildId": "guild", "channelId": "2", "gamemode": null, "confidential": true}"#
            ),
        ]
    );
}

#[tokio::test]
async fn should_load_the_stored_listeners_when_starting() {
    let test = TestDb::new().await;
    insert_json(
        &test.db,
        "discord",
        r#"{"guildId": "guild", "channelId": "1", "gamemode": "osu"}"#,
    )
    .await;
    insert_json(
        &test.db,
        "discord",
        r#"{"guildId": "guild", "channelId": "2", "confidential": true}"#,
    )
    .await;

    assert_eq!(source(&test).await.listeners(), vec![osu(), all()]);
}

#[tokio::test]
async fn should_find_listeners() {
    let test = TestDb::new().await;
    let source = with_three(&test).await;

    assert_eq!(source.listeners(), vec![osu(), all(), other()]);
    assert_eq!(source.find_by_guild_id("guild"), vec![osu(), all()]);
    assert_eq!(source.find_by_guild_id("unknown"), vec![]);
    assert_eq!(
        source.find_by_guild_id_and_channel_id("guild", "2"),
        Some(all())
    );
    assert_eq!(source.find_by_guild_id_and_channel_id("guild", "3"), None);
    assert_eq!(source.find_by_guild_id_and_channel_id("other", "2"), None);
}

#[tokio::test]
async fn should_replace_a_listener() {
    let test = TestDb::new().await;
    let source = with_three(&test).await;
    let updated = DiscordEventListener {
        gamemode: Some(Gamemode::Mania),
        ..osu()
    };

    assert_eq!(
        source
            .replace(&osu(), updated.clone())
            .await
            .unwrap()
            .modified,
        1
    );
    assert_eq!(source.listeners(), vec![all(), other(), updated.clone()]);
    assert_eq!(
        self::source(&test).await.listeners(),
        vec![updated, all(), other()]
    );
}

#[tokio::test]
async fn should_count_replacing_a_listener_with_the_same_configuration_as_modified() {
    let test = TestDb::new().await;
    let source = source(&test).await;
    source.create(osu()).await.unwrap();

    // The /planner register command would answer with an error otherwise
    assert_eq!(
        source.replace(&osu(), osu()).await.unwrap(),
        ReplaceResult {
            matched: 1,
            modified: 1
        }
    );
}

#[tokio::test]
async fn should_remove_a_listener() {
    let test = TestDb::new().await;
    let source = with_three(&test).await;

    assert_eq!(source.remove(&all()).await.unwrap(), 1);
    assert_eq!(source.remove(&all()).await.unwrap(), 0);
    assert_eq!(source.listeners(), vec![osu(), other()]);
    assert_eq!(self::source(&test).await.listeners(), vec![osu(), other()]);
}
