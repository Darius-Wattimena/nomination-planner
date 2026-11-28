//! The JSON of the models is the JSON the Kotlin backend answered in `contract/recorded/`, field order included. The models are
//! filled by hand here from the seed; putting them together is the services' work (phase 2).

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use bnplanner::model::{
    Beatmap, BeatmapEventType, BeatmapStatus, ExposedBeatmap, ExposedBeatmapEvent,
    ExposedBeatmapGamemode, ExposedBeatmapNominator, Gamemode, Id, PlannerBeatmap, PlannerMode,
    PlannerNominator, RankedBeatmap, RankedMode, RankedUpdate, Role, User,
};
use bnplanner::store::{BeatmapEventStore, BeatmapStore, UserStore};
use common::TestDb;
use serde::Serialize;
use serde_json::Value;

fn recorded(file: &str) -> Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../contract/recorded")
        .join(file);
    let step: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    step["response"]["body"].clone()
}

/// The same text as Jackson wrote, with the fields in the same order
fn assert_json(value: &impl Serialize, expected: &Value) {
    assert_eq!(
        serde_json::to_string(value).unwrap(),
        serde_json::to_string(expected).unwrap()
    );
}

fn id(text: &str) -> Id {
    Id::from(text)
}

struct Seeded {
    _test: TestDb,
    beatmaps: BeatmapStore,
    users: UserStore,
    events: BeatmapEventStore,
}

impl Seeded {
    async fn new() -> Self {
        let test = TestDb::with_seed().await;
        Seeded {
            beatmaps: BeatmapStore::load(&test.db).await.unwrap(),
            users: UserStore::load(&test.db).await.unwrap(),
            events: BeatmapEventStore::new(&test.db).await.unwrap(),
            _test: test,
        }
    }

    fn user(&self, id: &Id) -> Arc<User> {
        self.users.find_user(id).unwrap()
    }

    fn exposed(&self, beatmap: &Beatmap) -> ExposedBeatmap {
        ExposedBeatmap {
            osu_id: beatmap.osu_id.clone(),
            artist: beatmap.artist.clone(),
            title: beatmap.title.clone(),
            note: beatmap.note.clone(),
            mapper: self.user(&beatmap.mapper_id),
            status: beatmap.status,
            gamemodes: beatmap
                .gamemodes
                .iter()
                .map(|gamemode| ExposedBeatmapGamemode {
                    gamemode: gamemode.gamemode,
                    nominators: gamemode
                        .nominators
                        .iter()
                        .map(|nominator| ExposedBeatmapNominator {
                            nominator: self.user(&nominator.nominator_id),
                            has_nominated: nominator.has_nominated,
                        })
                        .collect(),
                    guessed: gamemode.guessed.then_some(true),
                })
                .collect(),
            date_added: beatmap.date_added,
            date_updated: beatmap.date_updated,
            date_ranked: beatmap.date_ranked,
            main_gamemodes: beatmap.main_gamemodes.clone(),
        }
    }
}

#[tokio::test]
async fn should_write_a_beatmap_with_its_users_as_jackson() {
    let seeded = Seeded::new().await;
    for (beatmap, file) in [
        ("204", "047-beatmap-204.json"),
        ("201", "044-beatmap-201.json"),
        ("102", "038-beatmap-102.json"),
    ] {
        let beatmap = seeded.beatmaps.find_by_id(&id(beatmap)).unwrap();
        assert_json(&seeded.exposed(&beatmap), &recorded(file));
    }
}

#[tokio::test]
async fn should_write_users_as_jackson() {
    let seeded = Seeded::new().await;
    let formers = recorded("026-former-all.json");
    let users: Vec<Arc<User>> = ["18", "14", "19", "15"]
        .iter()
        .map(|it| seeded.user(&id(it)))
        .collect();
    assert_json(&users, &formers);
    assert_eq!(seeded.user(&id("12")).gamemodes[1].role, Role::Nominator);
}

#[tokio::test]
async fn should_write_the_history_of_a_beatmap_as_jackson() {
    let seeded = Seeded::new().await;
    let events: Vec<ExposedBeatmapEvent> = seeded
        .events
        .find_newest(&id("102"), 100)
        .await
        .unwrap()
        .into_iter()
        .map(|event| ExposedBeatmapEvent {
            kind: event.kind,
            at: event.at,
            user: event.user_id.map(|it| seeded.user(&it)),
            gamemodes: event.gamemodes,
            nominator: event.nominator_id.map(|it| seeded.user(&it)),
            old_nominator: event.old_nominator_id.map(|it| seeded.user(&it)),
            status: event.status,
            osu_event: event.osu_event,
        })
        .collect();
    assert_eq!(events[1].kind, BeatmapEventType::Synced);
    assert_json(&events, &recorded("053-events-102.json"));
}

#[tokio::test]
async fn should_write_planner_beatmaps_as_jackson() {
    let seeded = Seeded::new().await;
    let planner = recorded("016-planner-full.json");
    for item in planner["beatmaps"].as_array().unwrap() {
        let beatmap = seeded
            .beatmaps
            .find_by_id(&id(item["id"].as_str().unwrap()))
            .unwrap();
        let mapper_known = seeded.users.find_user(&beatmap.mapper_id).is_some();
        let planner_beatmap = PlannerBeatmap {
            id: beatmap.osu_id.clone(),
            artist: beatmap.artist.clone(),
            title: beatmap.title.clone(),
            note: Some(beatmap.note.clone()).filter(|note| !note.is_empty()),
            mapper: beatmap.mapper_id.clone(),
            mapper_name: (!mapper_known).then(|| beatmap.mapper.clone()),
            status: beatmap.status,
            modes: beatmap
                .gamemodes
                .iter()
                .map(|gamemode| PlannerMode {
                    mode: gamemode.gamemode,
                    // Without the open spots at the end
                    by: gamemode.nominators[..gamemode
                        .nominators
                        .iter()
                        .rposition(|nominator| {
                            !nominator.nominator_id.is_missing() || nominator.has_nominated
                        })
                        .map_or(0, |last| last + 1)]
                        .iter()
                        .map(|nominator| PlannerNominator {
                            user: nominator.nominator_id.clone(),
                            done: nominator.has_nominated.then_some(true),
                        })
                        .collect(),
                })
                .collect(),
            main: beatmap.main_gamemodes.clone(),
            added: beatmap.date_added,
            updated: beatmap.date_updated,
        };
        assert_json(&planner_beatmap, item);
    }
}

#[tokio::test]
async fn should_write_the_ranked_feed_with_names_of_one_letter() {
    let seeded = Seeded::new().await;
    let ranked = recorded("021-ranked-full.json");
    let beatmaps: Vec<RankedBeatmap> = ["204", "201", "202", "203"]
        .iter()
        .map(|it| {
            let beatmap = seeded.beatmaps.find_by_id(&id(it)).unwrap();
            assert_eq!(beatmap.status, BeatmapStatus::Ranked);
            RankedBeatmap {
                id: beatmap.osu_id.clone(),
                title: beatmap.title.clone(),
                mapper: beatmap.mapper_id.clone(),
                ranked: beatmap.date_ranked.map(|it| it.seconds()),
                modes: beatmap
                    .gamemodes
                    .iter()
                    .map(|gamemode| RankedMode {
                        mode: gamemode.gamemode,
                        // Without the open spots
                        by: gamemode
                            .nominators
                            .iter()
                            .filter(|it| !it.nominator_id.is_missing())
                            .map(|it| it.nominator_id.clone())
                            .collect(),
                    })
                    .collect(),
                added: Some(beatmap.date_added.seconds()),
            }
        })
        .collect();
    let names: BTreeMap<Id, Box<str>> = ranked["names"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(id, name)| (Id::from(id.as_str()), name.as_str().unwrap().into()))
        .collect();
    let update = RankedUpdate {
        token: "<token>".to_owned(),
        is_complete: true,
        names,
        beatmaps,
        removed: vec![],
    };

    // The names are an object whose order means nothing, the rest is compared as text
    let mut written = serde_json::to_value(&update).unwrap();
    assert_eq!(written["names"], ranked["names"]);
    written["names"] = ranked["names"].clone();
    assert_json(&written, &ranked);
}

#[test]
fn should_read_and_write_the_export_shape_of_beatmaps() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../contract/import/ranked-export.json");
    let export: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let beatmaps: Vec<Beatmap> = serde_json::from_value(export["beatmaps"].clone()).unwrap();
    assert_eq!(beatmaps.len(), 3);
    assert_eq!(
        beatmaps[0].main_gamemodes.as_deref(),
        Some(&[Gamemode::Osu][..])
    );
    assert_eq!(beatmaps[2].date_ranked, None);

    // Written the same, but for the nulls Jackson leaves out
    let mut expected = export["beatmaps"][0].clone();
    assert_json(&beatmaps[0], &expected);
    expected = export["beatmaps"][2].clone();
    let object = expected.as_object_mut().unwrap();
    object.retain(|_, value| !value.is_null());
    assert_json(&beatmaps[2], &expected);

    let events: Vec<bnplanner::model::BeatmapEvent> =
        serde_json::from_value(export["events"].clone()).unwrap();
    assert_eq!(events[1].user_id, Some(id("2")));
    let users: Vec<User> = serde_json::from_value(export["users"].clone()).unwrap();
    assert_json(&users[0], &export["users"][0]);
    let roles: Vec<bnplanner::model::RoleChange> =
        serde_json::from_value(export["roleHistory"].clone()).unwrap();
    assert_json(&roles, &export["roleHistory"]);
}
