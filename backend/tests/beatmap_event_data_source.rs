//! [`BeatmapEventStore`]. The Kotlin backend tests it inside `BeatmapHistoryTest` (the service); its datasource tests are
//! ported here with their names: "Should keep every field of an event" and "Should find the beatmaps that reached a status
//! since a moment". The rest of `BeatmapHistoryTest` is in `beatmap_service.rs`,
//! `beatmap_sync.rs` and `osu_event.rs`.

mod common;

use bnplanner::model::{
    BeatmapEvent, BeatmapEventType, BeatmapStatus, BeatmapsetEventType, Gamemode, Id, Time,
};
use bnplanner::store::BeatmapEventStore;
use common::TestDb;
use common::planner::time;
use common::seed::{bytes, parse, stored_documents};
use mongodb::bson::{Bson, Document};

fn at() -> Time {
    time("2024-05-05T12:00:00Z")
}

fn id(text: &str) -> Id {
    Id::from(text)
}

async fn setup() -> (TestDb, BeatmapEventStore) {
    let test = TestDb::new().await;
    let events = BeatmapEventStore::new(&test.db).await.unwrap();
    (test, events)
}

fn status_event(
    beatmap: &str,
    kind: BeatmapEventType,
    at: Time,
    status: BeatmapStatus,
) -> BeatmapEvent {
    BeatmapEvent {
        status: Some(status),
        ..BeatmapEvent::new(beatmap, kind, at)
    }
}

#[tokio::test]
async fn should_keep_every_field_of_an_event() {
    let (_test, events) = setup().await;
    let full = BeatmapEvent {
        user_id: Some(id("20")),
        gamemodes: vec![Gamemode::Osu, Gamemode::Mania],
        nominator_id: Some(id("21")),
        old_nominator_id: Some(id("22")),
        status: Some(BeatmapStatus::Qualified),
        osu_event: Some(BeatmapsetEventType::Qualify),
        ..BeatmapEvent::new("1", BeatmapEventType::StatusChanged, at())
    };
    let bare = BeatmapEvent::new("1", BeatmapEventType::Synced, at().plus_seconds(1));
    events.insert(&full).await.unwrap();
    events.insert(&bare).await.unwrap();
    events
        .insert(&BeatmapEvent {
            beatmap_id: id("2"),
            ..bare.clone()
        })
        .await
        .unwrap();

    assert_eq!(
        events.find_newest(&id("1"), 10).await.unwrap(),
        vec![bare.clone(), full]
    );
    assert_eq!(events.find_newest(&id("1"), 1).await.unwrap(), vec![bare]);
}

#[tokio::test]
async fn should_find_the_beatmaps_that_reached_a_status_since_a_moment() {
    let (_test, events) = setup().await;
    events
        .insert(&status_event(
            "1",
            BeatmapEventType::StatusChanged,
            at(),
            BeatmapStatus::Qualified,
        ))
        .await
        .unwrap();
    events
        .insert(&status_event(
            "1",
            BeatmapEventType::Synced,
            at().plus_seconds(5),
            BeatmapStatus::Qualified,
        ))
        .await
        .unwrap();
    events
        .insert(&status_event(
            "2",
            BeatmapEventType::StatusChanged,
            at().plus_seconds(-1),
            BeatmapStatus::Qualified,
        ))
        .await
        .unwrap();
    events
        .insert(&status_event(
            "3",
            BeatmapEventType::StatusChanged,
            at(),
            BeatmapStatus::Ranked,
        ))
        .await
        .unwrap();

    assert_eq!(
        events
            .find_beatmaps_reaching(BeatmapStatus::Qualified, at())
            .await
            .unwrap(),
        [id("1")].into_iter().collect()
    );
}

// Added

#[tokio::test]
async fn should_store_an_event_in_the_expected_document_shape() {
    let (test, events) = setup().await;
    events
        .insert(&BeatmapEvent {
            user_id: Some(id("2")),
            gamemodes: vec![Gamemode::Osu],
            ..BeatmapEvent::new("102", BeatmapEventType::Added, time("2024-01-02T10:00:00Z"))
        })
        .await
        .unwrap();

    let mut stored = stored_documents(&test.db, "beatmapEvents").await.remove(0);
    assert!(matches!(stored.get("_id"), Some(Bson::ObjectId(_))));
    stored.remove("_id");
    assert_eq!(
        bytes(&stored),
        bytes(&parse(
            r#"{"beatmapId": "102", "type": "Added", "at": {"$date": "2024-01-02T10:00:00Z"}, "userId": "2", "gamemodes": ["osu"],
            "nominatorId": null, "oldNominatorId": null, "status": null, "osuEvent": null}"#
        ))
    );
}

#[tokio::test]
async fn should_find_everything_of_many_beatmaps_oldest_first() {
    let (_test, events) = setup().await;
    let all: Vec<BeatmapEvent> = (0..1200)
        .map(|it| {
            BeatmapEvent::new(
                Id::from(it % 600),
                BeatmapEventType::NoteChanged,
                at().plus_seconds(-it as i64),
            )
        })
        .collect();
    events.insert_all(&all).await.unwrap();

    let ids: Vec<Id> = (0..600).map(Id::from).collect();
    let found = events.find_all_of(&ids).await.unwrap();
    assert_eq!(found.len(), 1200);
    // Each batch of 500 beatmaps is oldest first
    assert!(
        found[..1000]
            .windows(2)
            .all(|pair| pair[0].at <= pair[1].at)
    );
    assert!(
        found[1000..]
            .windows(2)
            .all(|pair| pair[0].at <= pair[1].at)
    );
    assert_eq!(events.find_all_of(&[id("unknown")]).await.unwrap(), vec![]);
}

#[tokio::test]
async fn should_find_the_newest_the_last_recorded_first() {
    let (_test, events) = setup().await;
    events
        .insert(&BeatmapEvent::new("1", BeatmapEventType::Added, at()))
        .await
        .unwrap();
    events
        .insert(&BeatmapEvent::new(
            "1",
            BeatmapEventType::NominatorJoined,
            at(),
        ))
        .await
        .unwrap();
    events
        .insert(&BeatmapEvent::new(
            "1",
            BeatmapEventType::NoteChanged,
            at().plus_seconds(-1),
        ))
        .await
        .unwrap();

    let kinds: Vec<_> = events
        .find_newest(&id("1"), 10)
        .await
        .unwrap()
        .iter()
        .map(|it| it.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            BeatmapEventType::NominatorJoined,
            BeatmapEventType::Added,
            BeatmapEventType::NoteChanged
        ]
    );
}

#[tokio::test]
async fn should_create_the_indexes_of_the_kotlin_backend() {
    let (test, _events) = setup().await;
    let names = test
        .db
        .collection::<Document>("beatmapEvents")
        .list_index_names()
        .await
        .unwrap();
    for name in ["beatmapId_1_at_-1", "status_1_at_-1"] {
        assert!(names.contains(&name.to_owned()), "{name} in {names:?}");
    }
    // Creating them again when starting again changes nothing
    BeatmapEventStore::new(&test.db).await.unwrap();
}
