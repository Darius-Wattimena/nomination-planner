//! The documents of `contract/seed/`, which the Kotlin backend wrote: every one can be read, and writing what was read gives
//! the same bytes, through the same paths the planner writes them.

mod common;

use bnplanner::model::{BeatmapStatus, Date, Gamemode, Id, Role, RoleChangeSource};
use bnplanner::store::{
    self, BeatmapEventStore, BeatmapStore, DiscordListenerStore, HistoryImportStore, Progress,
    RoleHistoryStore, UserStore, stored_beatmap,
};
use common::TestDb;
use common::planner::time;
use common::seed;
use mongodb::Database;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Bson, Document, RawDocumentBuf};

fn id(text: &str) -> Id {
    Id::from(text)
}

/// The bytes of each document, sorted, with an ObjectId `_id` made the same, as a new one is made for each written
async fn bytes_of(database: &Database, collection: &str) -> Vec<Vec<u8>> {
    let mut all: Vec<Vec<u8>> = seed::stored_documents(database, collection)
        .await
        .into_iter()
        .map(|mut document| {
            if let Some(Bson::ObjectId(_)) = document.get("_id") {
                document.insert("_id", ObjectId::from_bytes([0; 12]));
            }
            seed::bytes(&document)
        })
        .collect();
    all.sort();
    all
}

#[tokio::test]
async fn should_read_every_document_of_the_seed() {
    let test = TestDb::with_seed().await;

    let beatmaps = BeatmapStore::load(&test.db).await.unwrap();
    assert_eq!(beatmaps.len(), seed::documents("beatmaps2").len());
    assert_eq!(beatmaps.len(), 13);
    let pending = beatmaps.find_by_id(&id("101")).unwrap();
    assert_eq!(pending.status, BeatmapStatus::Pending);
    assert_eq!(pending.mapper_id, id("10"));
    assert_eq!(&*pending.mapper, "Mapper Ten");
    assert_eq!(&*pending.note, "");
    assert_eq!(
        pending.gamemodes[0].nominators.len(),
        2,
        "the missing second nominator is filled in"
    );
    assert!(pending.gamemodes[0].nominators[1].nominator_id.is_missing());
    assert_eq!(pending.date_updated, time("2024-02-02T11:12:13.456Z"));
    let reset = beatmaps.find_by_id(&id("105")).unwrap();
    assert!(
        reset.gamemodes[0]
            .nominators
            .iter()
            .all(|it| it.nominator_id.is_missing() && !it.has_nominated)
    );
    assert_eq!(
        reset.main_gamemodes.as_deref(),
        Some(&[Gamemode::Fruits][..])
    );
    let hybrid = beatmaps.find_by_id(&id("107")).unwrap();
    assert!(hybrid.gamemodes[0].nominators[0].nominator_id.is_missing());
    assert_eq!(hybrid.gamemodes[0].nominators[1].nominator_id, id("3"));
    let guessed = beatmaps.find_by_id(&id("201")).unwrap();
    assert!(guessed.gamemodes.iter().all(|it| it.guessed));
    assert_eq!(guessed.date_ranked, Some(time("2016-05-01T00:00:00Z")));
    assert_eq!(
        beatmaps.find_by_id(&id("202")).unwrap().gamemodes[0]
            .nominators
            .len(),
        3
    );
    assert_eq!(beatmaps.find_by_id(&id("203")).unwrap().date_ranked, None);
    assert_eq!(
        beatmaps.find_by_id(&id("204")).unwrap().date_ranked,
        Some(time("2024-04-01T10:00:00.500Z"))
    );
    assert_eq!(
        &*beatmaps.find_by_id(&id("104")).unwrap().note,
        "DQ'd for metadata"
    );

    let users = UserStore::load(&test.db).await.unwrap();
    assert_eq!(users.all_users().len(), 14);
    let formerly = users.find_user(&id("14")).unwrap();
    assert_eq!(formerly.gamemodes[1].role, Role::Former);
    assert_eq!(formerly.restricted, None);
    assert_eq!(users.find_user(&id("16")).unwrap().restricted, Some(true));
    assert_eq!(users.find_user(&id("18")).unwrap().restricted, Some(false));
    assert_eq!(
        users.find_user(&id("17")).unwrap().interests.as_deref(),
        Some(&[Gamemode::Taiko, Gamemode::Mania][..])
    );
    assert_eq!(users.find_user(&id("2369776")).unwrap().gamemodes.len(), 0);

    let events = BeatmapEventStore::new(&test.db).await.unwrap();
    assert_eq!(
        events.list().await.unwrap().len(),
        seed::documents("beatmapEvents").len()
    );
    let of_102 = events.find_newest(&id("102"), 100).await.unwrap();
    assert_eq!(of_102.len(), 6);
    assert_eq!(of_102[0].osu_event.map(|it| it.as_str()), Some("NOMINATE"));
    assert_eq!(of_102[2].at, time("2024-02-01T09:30:00.250Z"));
    // Two at the same moment, the last recorded first
    assert_eq!(of_102[3].user_id, Some(id("12")));
    assert_eq!(of_102[4].user_id, Some(id("2")));
    assert_eq!(
        events.find_newest(&id("999999"), 100).await.unwrap().len(),
        2
    );

    let roles = RoleHistoryStore::new(&test.db).list().await.unwrap();
    assert_eq!(roles.len(), 6);
    assert!(roles.iter().all(|change| {
        seed::documents("roleHistory")
            .iter()
            .any(|document| document.get_str("_id").unwrap() == change.key())
    }));
    assert_eq!(roles[2].username.as_ref(), "Nat Old Name");
    assert_eq!(roles[3].source, RoleChangeSource::Osu);

    let history = HistoryImportStore::new(&test.db).await.unwrap();
    assert_eq!(
        history.find_progress().await.unwrap(),
        Progress {
            since: Some(Date::from_ymd(2015, 1, 1).unwrap()),
            cursor: Some("eyJyYW5rZWRfZGF0ZSI6MX0".to_owned()),
            pages: 3,
            done: false,
            seen: 120,
            imported: 7,
            nominations_from: Some(Date::from_ymd(2015, 2, 1).unwrap()),
            nominations_done: false,
            asked_about: 4,
            checked: 2,
            disagreed: 1,
        }
    );
    let guesses = history.find_guesses().await.unwrap();
    assert_eq!(guesses.len(), 1);
    assert_eq!(guesses[0].certain, vec![(id("3"), vec![Gamemode::Mania])]);
    assert_eq!(guesses[0].unknown, vec![id("2"), id("13"), id("15")]);
    assert_eq!(guesses[0].year, 2016);
    let nominations = history.find_nominations(&id("201")).await.unwrap();
    assert_eq!(
        nominations.iter().map(|it| it.id).collect::<Vec<_>>(),
        vec![5_000_001, 5_000_002]
    );
    assert_eq!(nominations[0].modes, None);
    assert_eq!(nominations[1].modes, Some(vec!["mania".to_owned()]));
    assert_eq!(history.find_nominations(&id("202")).await.unwrap().len(), 1);

    let discord = DiscordListenerStore::load(&test.db).await.unwrap();
    assert_eq!(discord.listeners().len(), 3);
    assert_eq!(discord.listeners()[0].gamemode, Some(Gamemode::Osu));
    assert!(discord.listeners()[2].confidential);
}

#[tokio::test]
async fn should_write_beatmaps_and_users_as_the_kotlin_backend_does() {
    let test = TestDb::with_seed().await;

    for raw in seed::raw_documents(&test.db, "beatmaps2").await {
        let document = Document::try_from(raw.as_ref()).unwrap();
        let written =
            stored_beatmap::to_document(&stored_beatmap::from_document(&document).unwrap());
        assert_eq!(
            RawDocumentBuf::from_document(&written).unwrap(),
            raw,
            "{document}"
        );
    }
    for raw in seed::raw_documents(&test.db, "users").await {
        let document = Document::try_from(raw.as_ref()).unwrap();
        let written = store::users::to_document(&store::users::from_document(&document).unwrap());
        assert_eq!(
            RawDocumentBuf::from_document(&written).unwrap(),
            raw,
            "{document}"
        );
    }
    for raw in seed::raw_documents(&test.db, "roleHistory").await {
        let document = Document::try_from(raw.as_ref()).unwrap();
        let written = store::role_history::to_document(
            &store::role_history::from_document(&document).unwrap(),
        );
        assert_eq!(
            RawDocumentBuf::from_document(&written).unwrap(),
            raw,
            "{document}"
        );
    }
    for raw in seed::raw_documents(&test.db, "beatmapEvents").await {
        let document = Document::try_from(raw.as_ref()).unwrap();
        let mut written =
            store::events::to_document(&store::events::from_document(&document).unwrap());
        written.insert("_id", document.get("_id").unwrap().clone());
        assert_eq!(
            RawDocumentBuf::from_document(&written).unwrap(),
            raw,
            "{document}"
        );
    }
}

/// Reads everything of the seed with the stores, writes it with the stores into an empty database, and compares
#[tokio::test]
async fn should_store_what_it_read_byte_for_byte() {
    let seeded = TestDb::with_seed().await;
    let empty = TestDb::new().await;

    let beatmaps = BeatmapStore::load(&seeded.db).await.unwrap();
    let copy = BeatmapStore::load(&empty.db).await.unwrap();
    let all: Vec<_> = beatmaps
        .list()
        .iter()
        .map(|beatmap| (**beatmap).clone())
        .collect();
    let (some, others) = all.split_at(5);
    assert_eq!(
        copy.insert_all_missing(some.to_vec()).await.unwrap().len(),
        5
    );
    for beatmap in others {
        copy.update(beatmap.clone()).await.unwrap();
    }

    let users = UserStore::load(&seeded.db).await.unwrap();
    let user_copy = UserStore::load(&empty.db).await.unwrap();
    let all: Vec<_> = users
        .all_users()
        .iter()
        .map(|user| (**user).clone())
        .collect();
    let (some, others) = all.split_at(7);
    user_copy.save_all(some.to_vec(), true).await.unwrap();
    assert_eq!(
        user_copy
            .save_all_missing(all.clone(), false)
            .await
            .unwrap()
            .len(),
        others.len()
    );
    user_copy.save_user(others[0].clone()).await.unwrap();

    let events = BeatmapEventStore::new(&seeded.db)
        .await
        .unwrap()
        .list()
        .await
        .unwrap();
    let event_copy = BeatmapEventStore::new(&empty.db).await.unwrap();
    event_copy.insert(&events[0]).await.unwrap();
    event_copy.insert_all(&events[1..]).await.unwrap();

    let roles = RoleHistoryStore::new(&seeded.db).list().await.unwrap();
    assert_eq!(
        RoleHistoryStore::new(&empty.db)
            .save_all(&roles)
            .await
            .unwrap(),
        roles.len()
    );

    let history = HistoryImportStore::new(&seeded.db).await.unwrap();
    let history_copy = HistoryImportStore::new(&empty.db).await.unwrap();
    history_copy
        .save_progress(&history.find_progress().await.unwrap())
        .await
        .unwrap();
    for guess in history.find_guesses().await.unwrap() {
        history_copy.save_guess(&guess).await.unwrap();
    }
    for beatmapset in ["201", "202"] {
        history_copy
            .save_nominations(&history.find_nominations(&id(beatmapset)).await.unwrap())
            .await
            .unwrap();
    }

    let discord = DiscordListenerStore::load(&seeded.db).await.unwrap();
    let discord_copy = DiscordListenerStore::load(&empty.db).await.unwrap();
    for listener in discord.listeners() {
        discord_copy.create(listener).await.unwrap();
    }

    for (collection, _) in seed::collections() {
        if collection == "migrations" {
            // Only the Kotlin backend writes it, when it migrates
            continue;
        }
        assert_eq!(
            bytes_of(&empty.db, &collection).await,
            bytes_of(&seeded.db, &collection).await,
            "{collection} is stored as the Kotlin backend stores it"
        );
    }
}

#[tokio::test]
async fn should_leave_the_migration_as_it_is_once_the_old_collection_is_outdated() {
    let test = TestDb::with_seed().await;
    BeatmapStore::load(&test.db).await.unwrap();

    assert_eq!(
        seed::stored_documents(&test.db, "migrations").await,
        seed::documents("migrations")
    );
}

#[tokio::test]
async fn should_mark_the_old_collection_outdated_like_the_kotlin_backend() {
    let test = TestDb::new().await;
    seed::insert_json(
        &test.db,
        "migrations",
        r#"{"_id": "beatmaps2", "date": {"$date": "2024-06-01T00:00:00Z"}}"#,
    )
    .await;
    BeatmapStore::load(&test.db).await.unwrap();

    assert_eq!(
        seed::stored_documents(&test.db, "migrations").await,
        vec![seed::parse(
            r#"{"_id": "beatmaps2", "date": {"$date": "2024-06-01T00:00:00Z"}, "oldIsOutdated": true}"#
        )]
    );
}
