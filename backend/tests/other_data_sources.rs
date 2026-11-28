//! [`RoleHistoryStore`], [`HistoryImportStore`] and [`FollowedStore`], which the Kotlin tests only cover through their services
//! and tasks (`TransferServiceTest`, `HistoryImportServiceTest`, `FollowGroupsTest`, `FollowBeatmapEventsTest`)

mod common;

use bnplanner::model::{
    Date, Gamemode, Id, NominationGroup, RoleChange, RoleChangeKind, RoleChangeSource,
};
use bnplanner::store::{
    FollowedStore, HistoryGuess, HistoryImportStore, NominationEvent, NominationKind, Progress,
    RoleHistoryStore,
};
use common::TestDb;
use common::planner::time;
use common::seed::{bytes, insert_json, parse, stored_documents};
use mongodb::bson::Document;

fn id(text: &str) -> Id {
    Id::from(text)
}

fn change(user: &str, kind: RoleChangeKind, gamemodes: &[Gamemode]) -> RoleChange {
    RoleChange {
        user_id: id(user),
        username: format!("User {user}").into(),
        group: NominationGroup::Bn,
        kind,
        at: Date::from_ymd(2024, 1, 20).unwrap(),
        gamemodes: gamemodes.into(),
        source: RoleChangeSource::Osu,
    }
}

// Role history

#[tokio::test]
async fn should_store_a_role_change_once_by_its_key() {
    let test = TestDb::new().await;
    let roles = RoleHistoryStore::new(&test.db);
    let removed = change("14", RoleChangeKind::Removed, &[Gamemode::Osu]);

    assert_eq!(
        roles
            .save_all(&[removed.clone(), removed.clone()])
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        roles
            .save_all(&[removed.clone(), change("14", RoleChangeKind::Added, &[])])
            .await
            .unwrap(),
        1
    );
    assert_eq!(roles.list().await.unwrap().len(), 2);
    assert_eq!(
        bytes(&stored_documents(&test.db, "roleHistory").await[0]),
        bytes(&parse(
            r#"{"_id": "Osu:14:BN:Removed:2024-01-20:osu", "userId": "14", "username": "User 14", "group": "BN", "kind": "Removed",
            "at": "2024-01-20", "gamemodes": ["osu"], "source": "Osu"}"#
        ))
    );
}

#[tokio::test]
async fn should_store_many_role_changes_in_batches() {
    let test = TestDb::new().await;
    let roles = RoleHistoryStore::new(&test.db);
    let changes: Vec<RoleChange> = (0..1100)
        .map(|it| change(&it.to_string(), RoleChangeKind::Added, &[]))
        .collect();

    assert_eq!(roles.save_all(&changes[..600]).await.unwrap(), 600);
    assert_eq!(roles.save_all(&changes).await.unwrap(), 500);
    assert_eq!(roles.list().await.unwrap().len(), 1100);
}

#[test]
fn should_key_a_role_change_like_the_kotlin_backend() {
    assert_eq!(
        change("13", RoleChangeKind::Added, &[]).key(),
        "Osu:13:BN:Added:2024-01-20:"
    );
    assert_eq!(
        change(
            "13",
            RoleChangeKind::Added,
            &[Gamemode::Osu, Gamemode::Taiko]
        )
        .key(),
        "Osu:13:BN:Added:2024-01-20:osu,taiko"
    );
}

// The ranked history import

#[tokio::test]
async fn should_start_without_progress() {
    let test = TestDb::new().await;
    assert_eq!(
        HistoryImportStore::new(&test.db)
            .await
            .unwrap()
            .find_progress()
            .await
            .unwrap(),
        Progress::default()
    );
}

#[tokio::test]
async fn should_store_the_progress_with_nulls_for_what_is_not_known() {
    let test = TestDb::new().await;
    let history = HistoryImportStore::new(&test.db).await.unwrap();
    let progress = Progress {
        pages: 2,
        seen: 5,
        ..Progress::default()
    };
    history
        .save_progress(&Progress {
            done: true,
            ..progress.clone()
        })
        .await
        .unwrap();
    history.save_progress(&progress).await.unwrap();

    assert_eq!(history.find_progress().await.unwrap(), progress);
    assert_eq!(
        stored_documents(&test.db, "historyImport")
            .await
            .iter()
            .map(bytes)
            .collect::<Vec<_>>(),
        vec![bytes(&parse(
            r#"{"_id": "ranked", "since": null, "cursor": null, "pages": 2, "done": false, "seen": 5, "imported": 0,
            "nominationsFrom": null, "nominationsDone": false, "askedAbout": 0, "checked": 0, "disagreed": 0}"#
        ))]
    );
}

#[tokio::test]
async fn should_read_progress_stored_before_its_newer_fields() {
    let test = TestDb::new().await;
    insert_json(
        &test.db,
        "historyImport",
        r#"{"_id": "ranked", "since": "2015-01-01", "pages": 3, "done": false, "seen": 7}"#,
    )
    .await;

    assert_eq!(
        HistoryImportStore::new(&test.db)
            .await
            .unwrap()
            .find_progress()
            .await
            .unwrap(),
        Progress {
            since: Some(Date::from_ymd(2015, 1, 1).unwrap()),
            pages: 3,
            seen: 7,
            ..Progress::default()
        }
    );
}

#[tokio::test]
async fn should_store_nominations_once_and_find_them_by_beatmap_set() {
    let test = TestDb::new().await;
    let history = HistoryImportStore::new(&test.db).await.unwrap();
    let nominate = NominationEvent {
        id: 5_000_001,
        beatmapset_id: id("201"),
        kind: NominationKind::Nominate,
        at: time("2016-04-20T00:00:00Z"),
        user_id: Some(id("2")),
        modes: Some(vec!["mania".to_owned()]),
    };
    let reset = NominationEvent {
        id: 5_000_002,
        kind: NominationKind::Reset,
        user_id: None,
        modes: None,
        ..nominate.clone()
    };
    history
        .save_nominations(&[nominate.clone(), reset.clone()])
        .await
        .unwrap();
    history
        .save_nominations(std::slice::from_ref(&nominate))
        .await
        .unwrap();

    assert_eq!(
        history.find_nominations(&id("201")).await.unwrap(),
        vec![nominate, reset]
    );
    assert_eq!(history.find_nominations(&id("202")).await.unwrap(), vec![]);
    let names = test
        .db
        .collection::<Document>("historyNominations")
        .list_index_names()
        .await
        .unwrap();
    assert!(names.contains(&"beatmapsetId_1".to_owned()), "{names:?}");
}

#[tokio::test]
async fn should_store_a_guess_with_the_order_of_its_nominators() {
    let test = TestDb::new().await;
    let history = HistoryImportStore::new(&test.db).await.unwrap();
    let guess = HistoryGuess {
        beatmap_id: id("201"),
        modes: vec![Gamemode::Osu, Gamemode::Mania],
        main: Gamemode::Osu,
        certain: vec![
            (id("9"), vec![Gamemode::Mania]),
            (id("10"), vec![Gamemode::Osu, Gamemode::Mania]),
        ],
        unknown: vec![id("2"), id("13")],
        year: 2016,
    };
    history.save_guess(&guess).await.unwrap();
    history.save_guess(&guess).await.unwrap();

    assert_eq!(history.find_guesses().await.unwrap(), vec![guess]);
}

// Followed

#[tokio::test]
async fn should_remember_the_last_event_handled() {
    let test = TestDb::new().await;
    let followed = FollowedStore::new(&test.db);

    assert_eq!(
        followed.find_last_id("beatmapset-events").await.unwrap(),
        None
    );
    followed
        .save_last_id("beatmapset-events", 5_000_000_000)
        .await
        .unwrap();
    followed
        .save_last_id("beatmapset-events", 5_000_000_001)
        .await
        .unwrap();
    followed.save_last_id("groups", 7).await.unwrap();

    assert_eq!(
        followed.find_last_id("beatmapset-events").await.unwrap(),
        Some(5_000_000_001)
    );
    assert_eq!(followed.find_last_id("groups").await.unwrap(), Some(7));
    // A long, as the Kotlin backend stores it and reads it with getLong
    assert_eq!(
        bytes(&stored_documents(&test.db, "followed").await[1]),
        bytes(&parse(
            r#"{"_id": "groups", "lastId": {"$numberLong": "7"}}"#
        ))
    );
}
