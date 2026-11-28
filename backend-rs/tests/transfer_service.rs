//! Moving ranked beatmaps between planners (`TransferServiceTest`), and moving them between the Kotlin and the Rust backend:
//! an export of either is read by the other.

mod common;
mod fake_osu;
mod planner;

use std::io::{Read, Write};
use std::sync::Arc;

use bnplanner::model::{
    Beatmap, BeatmapEvent, BeatmapEventType, BeatmapGamemode, BeatmapNominator, BeatmapStatus,
    Date, Gamemode, Id, NominationGroup, Role, RoleChange, RoleChangeKind, RoleChangeSource, Time,
    User, UserGamemode,
};
use bnplanner::service::transfer::{ImportError, PlannerExport, TransferService};
use common::planner::{beatmap, time};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use mongodb::bson::doc;
use planner::Planner;
use serde_json::Value;

fn transfer(planner: &Planner) -> Arc<TransferService> {
    let services = &planner.services;
    Arc::new(TransferService::new(
        services.beatmaps.clone(),
        services.events.clone(),
        services.users.clone(),
        services.user_service.clone(),
        services.role_history.clone(),
        services.clock.clone(),
    ))
}

fn ranked() -> Time {
    time("2015-03-08T10:00:00Z")
}

/// Three nominators, like some old beatmaps, and a mode marked as guessed
fn old() -> Beatmap {
    Beatmap {
        status: BeatmapStatus::Ranked,
        date_ranked: Some(ranked()),
        gamemodes: vec![BeatmapGamemode {
            guessed: true,
            ..BeatmapGamemode::new(
                Gamemode::Osu,
                vec![
                    BeatmapNominator::new(Id::from("20"), true),
                    BeatmapNominator::new(Id::from("21"), true),
                    BeatmapNominator::new(Id::from("22"), true),
                ],
            )
        }]
        .into(),
        ..beatmap("1")
    }
}

fn role() -> RoleChange {
    RoleChange {
        user_id: Id::from("20"),
        username: "Old name".into(),
        group: NominationGroup::Bat,
        kind: RoleChangeKind::Added,
        at: "2012-01-01".parse::<Date>().unwrap(),
        gamemodes: Vec::new().into(),
        source: RoleChangeSource::StaffLog,
    }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(bytes).unwrap();
    gzip.finish().unwrap()
}

fn gunzip(bytes: &[u8]) -> String {
    let mut text = String::new();
    GzDecoder::new(bytes).read_to_string(&mut text).unwrap();
    text
}

async fn export(planner: &Planner, service: &TransferService) -> Vec<u8> {
    planner.save(old()).await;
    planner.save(beatmap("2")).await;
    for id in ["10", "20", "21", "22"] {
        planner.user(id, &format!("User {id}"), &[]).await;
    }
    planner
        .services
        .events
        .insert(&BeatmapEvent {
            gamemodes: vec![Gamemode::Osu],
            status: Some(BeatmapStatus::Ranked),
            ..BeatmapEvent::new("1", BeatmapEventType::Added, ranked())
        })
        .await
        .unwrap();
    planner
        .services
        .role_history
        .save_all(&[role()])
        .await
        .unwrap();

    service.export().await.unwrap()
}

/// Like another planner, which doesn't have the beatmaps and knows only some of the users
async fn forget(planner: &Planner) {
    let services = &planner.services;
    services
        .beatmaps
        .delete_by_id(&Id::from("1"))
        .await
        .unwrap();
    services
        .beatmaps
        .delete_by_id(&Id::from("2"))
        .await
        .unwrap();
    planner
        .test
        .db
        .collection::<mongodb::bson::Document>("beatmapEvents")
        .delete_many(doc! {})
        .await
        .unwrap();
    services.users.forget_in_memory_users();
    for id in ["20", "21"] {
        services
            .users
            .save_user(User::new(id, &format!("Known {id}"), Vec::new()))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn should_only_move_the_ranked_beatmaps_with_their_history_and_users() {
    let planner = Planner::new().await;
    let service = transfer(&planner);
    let file = export(&planner, &service).await;
    let old = planner.stored("1");
    forget(&planner).await;

    let summary = service.check_bytes(&file).await.unwrap();
    assert_eq!(1, summary.new_beatmaps);
    assert_eq!(0, summary.known_beatmaps);
    assert_eq!(2, summary.new_users);
    assert_eq!(2, summary.known_users);
    assert!(
        planner
            .services
            .beatmaps
            .find_by_id(&Id::from("1"))
            .is_none()
    );

    let before = planner.services.users.changes().version();
    service.start_bytes(&file).await.unwrap();
    service.finish().await;
    // New users of ranked beatmaps don't wake whoever waits for the planner
    let changes = planner.services.users.changes();
    assert!(!changes.find_since(before, true).contains(&Id::from("22")));
    assert!(changes.find_since(before, false).contains(&Id::from("22")));

    assert_eq!(old, planner.stored("1"));
    assert!(
        planner
            .services
            .beatmaps
            .find_by_id(&Id::from("2"))
            .is_none()
    );
    let events = planner
        .services
        .events
        .find_newest(&Id::from("1"), 10)
        .await
        .unwrap();
    assert_eq!(1, events.len());
    // Who the planner knows stays as they are
    let known = planner.find_user("20").unwrap();
    assert_eq!("Known 20", &*known.username);
    // Known already, but now a former nominator of what the new beatmaps show they nominated
    assert_eq!(
        vec![UserGamemode::new(Gamemode::Osu, Role::Former)],
        known.gamemodes.to_vec()
    );
    assert_eq!("User 22", &*planner.find_user("22").unwrap().username);
    assert_eq!(
        vec![role()],
        planner.services.role_history.find_all().await.unwrap()
    );
    assert!(!service.find_status().running);
    assert_eq!(None, service.find_status().failed);
}

#[tokio::test]
async fn should_leave_the_beatmaps_it_has_as_they_are() {
    let planner = Planner::new().await;
    let service = transfer(&planner);
    let file = export(&planner, &service).await;
    planner
        .services
        .beatmaps
        .modify(&Id::from("1"), |it| {
            Some(Beatmap {
                title: "Changed here".into(),
                ..it.clone()
            })
        })
        .await
        .unwrap();

    assert_eq!(1, service.check_bytes(&file).await.unwrap().known_beatmaps);
    service.start_bytes(&file).await.unwrap();
    service.finish().await;

    assert_eq!("Changed here", &*planner.stored("1").title);
    let events = planner
        .services
        .events
        .find_newest(&Id::from("1"), 10)
        .await
        .unwrap();
    assert_eq!(1, events.len());
    assert_eq!(
        0,
        service.find_status().last.unwrap().new_beatmaps,
        "{:?}",
        service.find_status()
    );
}

#[tokio::test]
async fn should_never_import_a_beatmap_that_is_not_ranked() {
    let planner = Planner::new().await;
    let service = transfer(&planner);
    let export = PlannerExport {
        version: 1,
        exported_at: Time::now(),
        beatmaps: vec![Arc::new(Beatmap {
            status: BeatmapStatus::Nominated,
            ..beatmap("3")
        })],
        events: Vec::new(),
        users: Vec::new(),
        role_history: Vec::new(),
    };

    // Not gzipped, like an export someone unpacked
    let file = serde_json::to_vec(&export).unwrap();
    assert_eq!(1, service.check_bytes(&file).await.unwrap().not_ranked);
    service.start_bytes(&file).await.unwrap();
    service.finish().await;

    assert!(
        planner
            .services
            .beatmaps
            .find_by_id(&Id::from("3"))
            .is_none()
    );
}

#[tokio::test]
async fn should_refuse_what_is_not_an_export_of_this_version() {
    let planner = Planner::new().await;
    let service = transfer(&planner);
    let wrong = serde_json::to_vec(&PlannerExport {
        version: 2,
        exported_at: Time::now(),
        beatmaps: Vec::new(),
        events: Vec::new(),
        users: Vec::new(),
        role_history: Vec::new(),
    })
    .unwrap();

    assert_eq!(
        Err(ImportError(
            "This export has version 2, this planner reads version 1".to_owned()
        )),
        service.check_bytes(&wrong).await
    );
    let not_an_export = Err(ImportError(
        "This is not an export of the planner".to_owned(),
    ));
    assert_eq!(not_an_export, service.check_bytes(b"nope").await);
    assert_eq!(not_an_export, service.check_bytes(b"").await);
    assert_eq!(not_an_export, service.check_bytes(&gzip(b"[1,2]")).await);
    assert_eq!(
        not_an_export,
        service.check_bytes(&gzip(br#"{"beatmaps":[]}"#)).await
    );
    // A version and nothing else, or a broken list after it
    assert_eq!(
        not_an_export,
        service.check_bytes(&gzip(br#"{"version":1}"#)).await
    );
    assert_eq!(
        not_an_export,
        service
            .check_bytes(&gzip(
                br#"{"version":1,"exportedAt":"2024-07-01T12:00:00Z","beatmaps":[{"osuId":"1"}]}"#
            ))
            .await
    );
}

#[tokio::test]
async fn should_read_the_version_wherever_it_is_and_skip_what_it_does_not_know() {
    let planner = Planner::new().await;
    let service = transfer(&planner);
    let file = br#"{"beatmaps":[],"somethingNew":{"a":[1,{"b":null}]},"exportedAt":"2024-07-01T12:00:00Z","version":1}"#;

    let summary = service.check_bytes(&gzip(file)).await.unwrap();

    assert_eq!(time("2024-07-01T12:00:00Z"), summary.exported_at);
    assert_eq!(0, summary.new_beatmaps);
}

#[tokio::test]
async fn should_refuse_another_import_while_one_is_going() {
    let planner = Planner::new().await;
    let service = transfer(&planner);
    let file = export(&planner, &service).await;
    let held = service.hold().await;

    service.start_bytes(&file).await.unwrap();
    assert!(service.find_status().running);
    assert_eq!(
        Err(ImportError("Another import is still going".to_owned())),
        service.start_bytes(&file).await
    );

    drop(held);
    service.finish().await;
    assert!(!service.find_status().running);
}

#[tokio::test]
async fn should_read_an_export_in_batches() {
    let planner = Planner::new().await;
    let service = transfer(&planner);
    let beatmaps: Vec<Arc<Beatmap>> = (1..=1_234)
        .map(|id| {
            Arc::new(Beatmap {
                status: BeatmapStatus::Ranked,
                ..beatmap(&id.to_string())
            })
        })
        .collect();
    let events = (1..=1_234)
        .map(|id| BeatmapEvent::new(id.to_string(), BeatmapEventType::Added, ranked()))
        .collect();
    let export = PlannerExport {
        version: 1,
        exported_at: ranked(),
        beatmaps,
        events,
        users: Vec::new(),
        role_history: Vec::new(),
    };
    let file = gzip(&serde_json::to_vec(&export).unwrap());

    let summary = service.start_bytes(&file).await.unwrap();
    service.finish().await;

    assert_eq!(1_234, summary.new_beatmaps);
    assert_eq!(1_234, summary.events);
    assert_eq!(1_234, planner.services.beatmaps.len());
    assert_eq!(1_234, planner.services.events.list().await.unwrap().len());
    assert_eq!(None, service.find_status().failed);
}

// Between the Kotlin and the Rust backend

fn contract(path: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../contract")
        .join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|ex| panic!("reads {}: {ex}", path.display()))
}

/// What the Kotlin backend exported of the seed in `contract/recorded/` (after the steps before it), with a time for `<now>`
fn kotlin_export() -> Value {
    let step: Value = serde_json::from_str(&contract("recorded/273-export.json")).unwrap();
    let text = step["response"]["body"]
        .to_string()
        .replace("<now>", "2026-11-28T10:11:12.345Z");
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn should_import_an_export_of_the_kotlin_backend() {
    let planner = Planner::new().await;
    let service = transfer(&planner);
    let kotlin = kotlin_export();
    let file = gzip(kotlin.to_string().as_bytes());

    let summary = service.start_bytes(&file).await.unwrap();
    service.finish().await;
    assert_eq!(None, service.find_status().failed);

    let count = |name: &str| kotlin[name].as_array().unwrap().len();
    assert_eq!(count("beatmaps"), summary.new_beatmaps);
    assert_eq!(count("users"), summary.new_users);
    assert_eq!(count("events"), summary.events);
    assert_eq!(count("roleHistory"), summary.role_changes);
    assert_eq!(count("beatmaps"), planner.services.beatmaps.len());

    // Everything arrived as the Kotlin backend wrote it: exporting it again gives the same beatmaps, events and role changes
    let again: Value = serde_json::from_str(&gunzip(&service.export().await.unwrap())).unwrap();
    let sorted_beatmaps = |export: &Value| {
        let mut beatmaps = export["beatmaps"].as_array().unwrap().clone();
        beatmaps.sort_by_key(|it| it["osuId"].as_str().unwrap().to_owned());
        beatmaps
    };
    assert_eq!(sorted_beatmaps(&kotlin), sorted_beatmaps(&again));
    let by_text = |export: &Value, name: &str| {
        let mut values: Vec<String> = export[name]
            .as_array()
            .unwrap()
            .iter()
            .map(Value::to_string)
            .collect();
        values.sort();
        values
    };
    assert_eq!(by_text(&kotlin, "events"), by_text(&again, "events"));
    assert_eq!(
        by_text(&kotlin, "roleHistory"),
        by_text(&again, "roleHistory")
    );
    // The users who were known stay as they were, those who weren't are known now with what the export said of them, and
    // become former nominators of what they nominated
    for user in kotlin["users"].as_array().unwrap() {
        let id = user["osuId"].as_str().unwrap();
        let known = planner
            .find_user(id)
            .unwrap_or_else(|| panic!("user {id} is imported"));
        assert_eq!(user["username"].as_str().unwrap(), &*known.username);
    }
}

#[tokio::test]
async fn should_import_the_export_the_kotlin_backend_was_given() {
    let planner = Planner::with_seed().await;
    let service = transfer(&planner);
    let file = gzip(contract("import/ranked-export.json").as_bytes());

    // As the Kotlin backend answered in steps import-check and import-status-done
    let summary = service.check_bytes(&file).await.unwrap();
    let recorded: Value =
        serde_json::from_str(&contract("recorded/275-import-check.json")).unwrap();
    assert_eq!(
        recorded["response"]["body"],
        serde_json::to_value(&summary).unwrap()
    );

    service.start_bytes(&file).await.unwrap();
    service.finish().await;
    let recorded: Value =
        serde_json::from_str(&contract("recorded/285-import-status-done.json")).unwrap();
    assert_eq!(
        recorded["response"]["body"],
        serde_json::to_value(service.find_status()).unwrap()
    );

    let imported = planner.stored("205");
    assert_eq!("Imported Ranked", &*imported.title);
    assert_eq!(
        "Imported Nominator",
        &*planner.find_user("800").unwrap().username
    );
    assert!(
        planner
            .services
            .beatmaps
            .find_by_id(&Id::from("108"))
            .is_none()
    );
}

/// Each object has only fields of its Kotlin data class, in the order of the data class, as Jackson writes them
fn assert_shape(export: &Value) {
    let in_order = |name: &str, object: &Value, order: &[&str]| {
        let mut at = 0;
        for key in object.as_object().unwrap().keys() {
            let position = order.iter().position(|it| it == key).unwrap_or_else(|| {
                panic!("{name} has a field {key} the Kotlin backend doesn't know")
            });
            assert!(position >= at, "{name}: {key} is out of order in {object}");
            at = position;
        }
    };
    in_order(
        "export",
        export,
        &[
            "version",
            "exportedAt",
            "beatmaps",
            "events",
            "users",
            "roleHistory",
        ],
    );
    for beatmap in export["beatmaps"].as_array().unwrap() {
        in_order(
            "beatmap",
            beatmap,
            &[
                "osuId",
                "artist",
                "title",
                "note",
                "mapper",
                "mapperId",
                "status",
                "gamemodes",
                "dateAdded",
                "dateUpdated",
                "dateRanked",
                "mainGamemodes",
            ],
        );
        for mode in beatmap["gamemodes"].as_array().unwrap() {
            in_order("gamemode", mode, &["gamemode", "nominators", "guessed"]);
            for nominator in mode["nominators"].as_array().unwrap() {
                in_order("nominator", nominator, &["nominatorId", "hasNominated"]);
            }
        }
    }
    for event in export["events"].as_array().unwrap() {
        in_order(
            "event",
            event,
            &[
                "beatmapId",
                "type",
                "at",
                "userId",
                "gamemodes",
                "nominatorId",
                "oldNominatorId",
                "status",
                "osuEvent",
            ],
        );
    }
    for user in export["users"].as_array().unwrap() {
        in_order(
            "user",
            user,
            &["osuId", "username", "gamemodes", "restricted", "interests"],
        );
        for mode in user["gamemodes"].as_array().unwrap() {
            in_order("user gamemode", mode, &["gamemode", "role"]);
        }
    }
    for change in export["roleHistory"].as_array().unwrap() {
        in_order(
            "role change",
            change,
            &[
                "userId",
                "username",
                "group",
                "kind",
                "at",
                "gamemodes",
                "source",
            ],
        );
    }
}

#[tokio::test]
async fn should_export_in_the_shape_of_the_kotlin_backend() {
    let planner = Planner::with_seed().await;
    let service = transfer(&planner);

    let rust: Value = serde_json::from_str(&gunzip(&service.export().await.unwrap())).unwrap();
    let kotlin = kotlin_export();

    assert_eq!(1, rust["version"]);
    assert_shape(&kotlin);
    assert_shape(&rust);
    for name in ["beatmaps", "events", "users", "roleHistory"] {
        assert!(
            !rust[name].as_array().unwrap().is_empty(),
            "{name} are exported"
        );
    }
    // A beatmap no step before the export changed is written exactly the same
    let find = |export: &Value, id: &str| {
        export["beatmaps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it["osuId"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("beatmap {id} is exported"))
    };
    assert_eq!(
        serde_json::to_string(&find(&kotlin, "203")).unwrap(),
        serde_json::to_string(&find(&rust, "203")).unwrap()
    );
    // And everything the Kotlin backend wrote reads back to the same JSON
    let read: PlannerExport = serde_json::from_value(kotlin.clone()).unwrap();
    assert_eq!(kotlin, serde_json::to_value(&read).unwrap());
}
