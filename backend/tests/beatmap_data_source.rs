//! `BeatmapDataSourceTest` of the Kotlin backend, for [`BeatmapStore`].
//!
//! Not ported, as the old collection `beatmaps` and its migration aren't (production migrated, `keep-old` is off): "Should store
//! the old document shape as well", "Should use the old collection right away and copy it", "Should continue where it stopped
//! and only copy what changed", "Should migrate while beatmaps change", "Should keep using the old collection until it is fully
//! copied", "Should never go back to the old collection once it is not kept anymore", "Should report what could not be copied",
//! "Should migrate in the background" and "Should keep running when migrating fails". The tests that also looked at the old
//! collection only look at `beatmaps2`. "Should read every stored status" and "Should ignore unknown stored fields and read
//! missing or null dates" read `beatmaps2` documents instead of old ones.
//!
//! Added: what changing a beatmap marks in the change log, and that a change that changes nothing writes and marks nothing.

mod common;

use std::sync::Arc;

use bnplanner::model::{
    Beatmap, BeatmapGamemode, BeatmapNominator, BeatmapStatus, Gamemode, Id, PageLimit, Time,
};
use bnplanner::store::BeatmapStore;
use common::TestDb;
use common::planner::{beatmap, ids, mode, mode_nominated, time, updated};
use common::seed::{bytes, insert_json, parse, stored_documents};
use mongodb::bson::Document;

const COLLECTION: &str = "beatmaps2";

fn all(_: &Beatmap) -> bool {
    true
}

fn id(text: &str) -> Id {
    Id::from(text)
}

fn complete() -> Beatmap {
    Beatmap {
        gamemodes: vec![
            mode_nominated(Gamemode::Fruits, "5", "0", true, false),
            mode(Gamemode::Osu, "0", "-2"),
            mode(Gamemode::Taiko, "0", "0"),
        ]
        .into(),
        status: BeatmapStatus::Disqualified,
        note: "note".into(),
        date_ranked: Some(time("2024-03-03T00:00:00Z")),
        main_gamemodes: Some(vec![Gamemode::Fruits, Gamemode::Osu].into()),
        ..beatmap("1")
    }
}

struct Test {
    test: TestDb,
    source: BeatmapStore,
}

impl Test {
    async fn new() -> Self {
        let test = TestDb::new().await;
        let source = BeatmapStore::load(&test.db).await.unwrap();
        Test { test, source }
    }

    /// The backend started again
    async fn open(&self) -> BeatmapStore {
        BeatmapStore::load(&self.test.db).await.unwrap()
    }

    async fn stored(&self) -> Vec<Document> {
        stored_documents(&self.test.db, COLLECTION).await
    }

    async fn insert_sorted(&self, amount: i64) {
        self.source
            .insert_many((1..=amount).map(|it| Beatmap {
                date_updated: updated().plus_seconds(-it),
                ..beatmap(&it.to_string())
            }))
            .await
            .unwrap();
    }
}

fn sorted_set(beatmaps: Vec<Arc<Beatmap>>) -> Vec<Beatmap> {
    let mut beatmaps: Vec<Beatmap> = beatmaps.iter().map(|it| (**it).clone()).collect();
    beatmaps.sort_by(|a, b| a.osu_id.cmp(&b.osu_id));
    beatmaps
}

fn numbers(beatmaps: Vec<Arc<Beatmap>>) -> Vec<i64> {
    ids(&beatmaps)
        .iter()
        .map(|it| it.parse().unwrap())
        .collect()
}

// Storing

#[tokio::test]
async fn should_store_a_beatmap_in_the_expected_document_shape() {
    let t = Test::new().await;
    t.source.insert_one(complete()).await.unwrap();

    // Byte for byte, so also the order of the fields and the kind of numbers
    assert_eq!(
        t.stored().await.iter().map(bytes).collect::<Vec<_>>(),
        vec![bytes(&parse(
            r#"{"_id": 1, "artist": "Artist 1", "title": "Title 1", "mapper": 10, "mapperName": "Mapper", "status": 3,
            "modes": [
                {"mode": "fruits", "by": [{"user": 5, "done": true}]},
                {"mode": "osu", "by": [{"user": 0}, {"user": -2}]},
                {"mode": "taiko", "by": []}],
            "added": {"$date": "2024-01-01T10:00:00Z"}, "updated": {"$date": "2024-02-02T11:12:13.456Z"},
            "note": "note", "ranked": {"$date": "2024-03-03T00:00:00Z"}, "main": ["fruits", "osu"]}"#
        ))]
    );
}

#[tokio::test]
async fn should_store_as_little_as_possible() {
    let t = Test::new().await;
    t.source.insert_one(beatmap("1")).await.unwrap();

    let keys: Vec<String> = t.stored().await[0].keys().cloned().collect();
    assert_eq!(
        keys,
        [
            "_id",
            "artist",
            "title",
            "mapper",
            "mapperName",
            "status",
            "modes",
            "added",
            "updated"
        ]
    );
}

#[tokio::test]
async fn should_read_the_same_from_both_collections() {
    // Only beatmaps2 is left, so: what is stored reads back the same after a restart
    let t = Test::new().await;
    let mut maps = vec![
        complete(),
        beatmap("2"),
        beatmap("text"),
        beatmap("007"),
        beatmap("99999999999"),
    ];
    maps.extend(
        BeatmapStatus::ALL
            .iter()
            .enumerate()
            .map(|(ordinal, status)| Beatmap {
                status: *status,
                ..beatmap(&format!("5{ordinal}"))
            }),
    );
    t.source.insert_many(maps.clone()).await.unwrap();

    maps.sort_by(|a, b| a.osu_id.cmp(&b.osu_id));
    assert_eq!(sorted_set(t.open().await.list()), maps);
    // Only an id that reads as exactly the same number is stored as one
    let stored_ids: Vec<String> = t
        .stored()
        .await
        .iter()
        .map(|it| format!("{}", it.get("_id").unwrap()))
        .collect();
    for expected in ["1", "2", "\"text\"", "\"007\"", "\"99999999999\""] {
        assert!(
            stored_ids.contains(&expected.to_owned()),
            "{expected} in {stored_ids:?}"
        );
    }
}

#[tokio::test]
async fn should_only_insert_a_beatmap_that_is_missing() {
    let t = Test::new().await;
    let first = Beatmap {
        note: "first".into(),
        ..beatmap("1")
    };
    let second = Beatmap {
        note: "second".into(),
        ..beatmap("1")
    };

    assert_eq!(t.source.insert_if_missing(first).await.unwrap(), None);
    assert_eq!(
        &*t.source
            .insert_if_missing(second)
            .await
            .unwrap()
            .unwrap()
            .note,
        "first"
    );
    assert_eq!(&*t.source.find_by_id(&id("1")).unwrap().note, "first");
}

#[tokio::test]
async fn should_still_read_beatmaps_that_were_marked_as_ready() {
    let t = Test::new().await;
    insert_json(
        &t.test.db,
        COLLECTION,
        r#"{"_id": 7, "artist": "Artist 7", "title": "Title 7", "mapper": 10, "mapperName": "Mapper", "status": 5,
        "modes": [{"mode": "osu", "by": [], "ready": true}],
        "added": {"$date": "2024-01-01T10:00:00Z"}, "updated": {"$date": "2024-02-02T11:12:13.456Z"}}"#,
    )
    .await;

    assert_eq!(
        t.open().await.find_by_id(&id("7")).as_deref(),
        Some(&beatmap("7"))
    );
}

#[tokio::test]
async fn should_store_dates_in_milliseconds() {
    let t = Test::new().await;
    t.source
        .insert_one(Beatmap {
            date_updated: time("2024-02-02T11:12:13.456789Z"),
            date_ranked: Some(time("2024-02-02T11:12:13.456789Z")),
            ..beatmap("1")
        })
        .await
        .unwrap();

    assert_eq!(
        t.source.find_by_id(&id("1")).unwrap().date_updated,
        updated()
    );
    assert_eq!(
        t.source.find_by_id(&id("1")).unwrap().date_ranked,
        Some(updated())
    );
    assert_eq!(
        sorted_set(t.source.list()),
        sorted_set(t.open().await.list())
    );
}

#[tokio::test]
async fn should_always_have_two_nominators() {
    let t = Test::new().await;
    let single = BeatmapGamemode::new(Gamemode::Osu, vec![BeatmapNominator::new(id("5"), false)]);
    t.source
        .insert_one(Beatmap {
            gamemodes: vec![single].into(),
            ..beatmap("1")
        })
        .await
        .unwrap();

    assert_eq!(
        &*t.source.find_by_id(&id("1")).unwrap().gamemodes,
        &[mode(Gamemode::Osu, "5", "0")]
    );
}

#[tokio::test]
async fn should_replace_a_beatmap_or_add_it_when_it_doesnt_exist() {
    let t = Test::new().await;
    t.source
        .update(Beatmap {
            note: "added".into(),
            date_ranked: Some(updated()),
            ..beatmap("1")
        })
        .await
        .unwrap();
    t.source
        .update(Beatmap {
            note: "replaced".into(),
            ..beatmap("1")
        })
        .await
        .unwrap();

    assert_eq!(
        sorted_set(t.source.list()),
        vec![Beatmap {
            note: "replaced".into(),
            ..beatmap("1")
        }]
    );
    assert!(!t.stored().await[0].contains_key("ranked"));
}

#[tokio::test]
async fn should_not_insert_a_beatmap_twice() {
    let t = Test::new().await;
    t.source.insert_one(beatmap("1")).await.unwrap();

    assert!(
        t.source
            .insert_one(Beatmap {
                note: "other".into(),
                ..beatmap("1")
            })
            .await
            .is_err()
    );
    assert_eq!(&*t.source.find_by_id(&id("1")).unwrap().note, "");
}

#[tokio::test]
async fn should_list_count_find_and_delete() {
    let t = Test::new().await;
    assert_eq!(t.source.find_by_id(&id("1")), None);
    assert!(!t.source.delete_by_id(&id("1")).await.unwrap());

    t.insert_sorted(3).await;
    let mut listed = ids(&t.source.list());
    listed.sort();
    assert_eq!(listed, ["1", "2", "3"]);
    assert_eq!(t.source.count(all), 3);
    assert_eq!(t.source.count(|it| it.osu_id == "2"), 1);
    assert!(t.source.delete_by_id(&id("2")).await.unwrap());
    let mut reopened = ids(&t.open().await.list());
    reopened.sort();
    assert_eq!(reopened, ["1", "3"]);
    assert_eq!(t.stored().await.len(), 2);
}

// Finding

#[tokio::test]
async fn should_sort_on_status_and_then_on_the_latest_update() {
    let t = Test::new().await;
    for (name, status, updated) in [
        ("old", BeatmapStatus::Pending, updated().plus_seconds(-5)),
        ("ranked", BeatmapStatus::Ranked, updated().plus_seconds(5)),
        ("same", BeatmapStatus::Pending, updated()),
        ("new", BeatmapStatus::Pending, updated()),
        (
            "qualified",
            BeatmapStatus::Qualified,
            updated().plus_seconds(-9),
        ),
    ] {
        t.source
            .insert_one(Beatmap {
                status,
                date_updated: updated,
                ..beatmap(name)
            })
            .await
            .unwrap();
    }

    let expected = ["qualified", "new", "same", "old", "ranked"];
    assert_eq!(ids(&t.source.find_range(all, 0, 10)), expected);
    assert_eq!(ids(&t.source.find_page(all, 1, PageLimit::Ten)), expected);
    assert_eq!(ids(&t.source.find_all(all)), expected);
    assert_eq!(
        ids(&t.source.find_all(|it| it.status == BeatmapStatus::Ranked)),
        ["ranked"]
    );
}

#[tokio::test]
async fn should_find_a_page() {
    let t = Test::new().await;
    t.insert_sorted(120).await;

    let page = |number: i64, limit: PageLimit| numbers(t.source.find_page(all, number, limit));

    assert_eq!(page(1, PageLimit::Ten), (1..=10).collect::<Vec<_>>());
    assert_eq!(page(0, PageLimit::Ten), (1..=10).collect::<Vec<_>>());
    assert_eq!(page(-1, PageLimit::Ten), (1..=10).collect::<Vec<_>>());
    assert_eq!(page(2, PageLimit::Ten), (11..=20).collect::<Vec<_>>());
    assert_eq!(page(3, PageLimit::Twenty), (41..=60).collect::<Vec<_>>());
    assert_eq!(page(3, PageLimit::Fifty), (101..=120).collect::<Vec<_>>());
    assert_eq!(page(4, PageLimit::Fifty), Vec::<i64>::new());
}

#[tokio::test]
async fn should_find_a_range() {
    let t = Test::new().await;
    t.insert_sorted(30).await;

    let range = |from: i64, to: i64| numbers(t.source.find_range(all, from, to));

    assert_eq!(range(0, 10), (1..=10).collect::<Vec<_>>());
    assert_eq!(range(5, 10), (6..=10).collect::<Vec<_>>());
    assert_eq!(range(25, 100), (26..=30).collect::<Vec<_>>());
    assert_eq!(range(0, 2000), (1..=30).collect::<Vec<_>>());
    assert_eq!(range(-5, 5), (1..=5).collect::<Vec<_>>());
    assert_eq!(range(5, 5), Vec::<i64>::new());
    assert_eq!(range(10, 5), Vec::<i64>::new());
}

#[tokio::test]
async fn should_stop_finding_once_the_page_is_full() {
    let t = Test::new().await;
    t.insert_sorted(100).await;
    let looked_at = std::sync::atomic::AtomicUsize::new(0);

    let found = t.source.find_range(
        |_| {
            looked_at.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            true
        },
        10,
        20,
    );

    assert_eq!(found.len(), 10);
    assert_eq!(looked_at.into_inner(), 20);
}

#[tokio::test]
async fn should_keep_the_sorted_beatmaps_until_one_changes() {
    let t = Test::new().await;
    t.insert_sorted(3).await;

    let first = t.source.sorted();
    assert!(Arc::ptr_eq(&first, &t.source.sorted()));
    t.source
        .update(Beatmap {
            date_updated: updated().plus_seconds(10),
            ..beatmap("3")
        })
        .await
        .unwrap();
    let changed = t.source.sorted();
    assert!(!Arc::ptr_eq(&first, &changed));
    assert_eq!(ids(&changed), ["3", "1", "2"]);
}

// Reading the stored statuses, in beatmaps2

#[tokio::test]
async fn should_read_every_stored_status() {
    for status in BeatmapStatus::ALL {
        let t = Test::new().await;
        insert_json(
            &t.test.db,
            COLLECTION,
            &format!(
                r#"{{"_id": 7, "artist": "Artist 7", "title": "Title 7", "mapper": 10, "mapperName": "Mapper", "status": {},
                "modes": [{{"mode": "osu", "by": []}}],
                "added": {{"$date": "2024-01-01T10:00:00Z"}}, "updated": {{"$date": "2024-02-02T11:12:13.456Z"}}}}"#,
                status.priority()
            ),
        )
        .await;

        assert_eq!(
            t.open().await.find_by_id(&id("7")).as_deref(),
            Some(&Beatmap {
                status: *status,
                ..beatmap("7")
            })
        );
    }
}

#[tokio::test]
async fn should_ignore_unknown_stored_fields_and_read_missing_or_null_dates() {
    let t = Test::new().await;
    let document = |id: &str, extra: &str| {
        format!(
            r#"{{"_id": {id}, "artist": "Artist {id}", "title": "Title {id}", "mapper": 10, "mapperName": "Mapper", "status": 5, {extra}
            "modes": [{{"mode": "osu", "by": []}}],
            "added": {{"$date": "2024-01-01T10:00:00Z"}}, "updated": {{"$date": "2024-02-02T11:12:13.456Z"}}}}"#
        )
    };
    insert_json(
        &t.test.db,
        COLLECTION,
        &document("7", r#""ranked": null, "main": null, "legacy": {"a": 1},"#),
    )
    .await;
    insert_json(&t.test.db, COLLECTION, &document("8", "")).await;
    // Unreadable, left out
    insert_json(
        &t.test.db,
        COLLECTION,
        &document("9", r#""status": 9,"#).replace(r#""status": 5, "#, ""),
    )
    .await;

    assert_eq!(
        sorted_set(t.open().await.list()),
        vec![beatmap("7"), beatmap("8")]
    );
}

// What it marks, and changes that change nothing

#[tokio::test]
async fn should_mark_every_change_for_the_planner_while_in_progress() {
    let t = Test::new().await;
    let changes = t.source.changes();
    t.source.insert_one(beatmap("1")).await.unwrap();
    t.source
        .insert_one(Beatmap {
            status: BeatmapStatus::Ranked,
            ..beatmap("2")
        })
        .await
        .unwrap();

    assert_eq!(changes.version(), 2);
    assert_eq!(changes.find_since(0, false), [id("1"), id("2")]);
    assert_eq!(changes.find_since(0, true), [id("1")]);

    // Leaving the planner is something the planner shows
    t.source
        .update(Beatmap {
            status: BeatmapStatus::Ranked,
            ..beatmap("1")
        })
        .await
        .unwrap();
    assert_eq!(changes.find_since(2, true), [id("1")]);
    t.source.delete_by_id(&id("2")).await.unwrap();
    assert_eq!(changes.find_since(3, false), [id("2")]);
    assert_eq!(changes.find_since(3, true), Vec::<Id>::new());
}

#[tokio::test]
async fn should_not_store_or_mark_a_modification_that_changes_nothing() {
    let t = Test::new().await;
    t.source.insert_one(beatmap("1")).await.unwrap();
    let version = t.source.changes().version();
    t.test
        .db
        .collection::<Document>(COLLECTION)
        .delete_many(Document::new())
        .await
        .unwrap();

    let unchanged = t
        .source
        .modify(&id("1"), |current| Some(current.clone()))
        .await
        .unwrap();
    let only_moved = t
        .source
        .modify(&id("1"), |current| {
            Some(Beatmap {
                date_updated: Time::now(),
                ..current.clone()
            })
        })
        .await
        .unwrap();
    let refused = t.source.modify(&id("1"), |_| None).await.unwrap();
    let unknown = t
        .source
        .modify(&id("2"), |current| Some(current.clone()))
        .await
        .unwrap();
    let same = t.source.update(beatmap("1")).await.unwrap();

    assert_eq!(
        (unchanged, only_moved, refused, unknown),
        (None, None, None, None)
    );
    assert_eq!(*same, beatmap("1"));
    assert_eq!(t.source.changes().version(), version);
    assert_eq!(
        t.stored().await,
        Vec::<Document>::new(),
        "nothing was written"
    );
}

#[tokio::test]
async fn should_store_and_mark_a_modification() {
    let t = Test::new().await;
    t.source.insert_one(beatmap("1")).await.unwrap();

    let changed = t
        .source
        .modify(&id("1"), |current| {
            Some(Beatmap {
                note: "changed".into(),
                ..current.clone()
            })
        })
        .await
        .unwrap();

    assert_eq!(
        changed.as_deref(),
        Some(&Beatmap {
            note: "changed".into(),
            ..beatmap("1")
        })
    );
    assert_eq!(t.source.changes().version(), 2);
    assert_eq!(t.stored().await[0].get_str("note").unwrap(), "changed");
}

#[tokio::test]
async fn should_insert_many_in_batches_and_skip_known_ones() {
    let t = Test::new().await;
    t.source
        .insert_one(Beatmap {
            note: "known".into(),
            ..beatmap("1")
        })
        .await
        .unwrap();

    let mut batch: Vec<Beatmap> = (1..=1203).map(|it| beatmap(&it.to_string())).collect();
    batch.push(Beatmap {
        note: "twice".into(),
        ..beatmap("5")
    });
    let added = t.source.insert_all_missing(batch).await.unwrap();

    assert_eq!(added.len(), 1202);
    assert_eq!(t.stored().await.len(), 1203);
    assert_eq!(&*t.source.find_by_id(&id("1")).unwrap().note, "known");
    assert_eq!(&*t.source.find_by_id(&id("5")).unwrap().note, "");
    assert_eq!(t.open().await.len(), 1203);
    assert_eq!(t.source.changes().version(), 1203);
}
