//! `RankedServiceTest` of the Kotlin backend, for [`RankedService`].
//!
//! Added: the snapshot is kept gzipped with an `ETag`, the same as long as it isn't put together again, and the fingerprint
//! of the ranked beatmaps is the Kotlin backend's.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use bnplanner::model::{Beatmap, BeatmapStatus, Gamemode};
use bnplanner::osu::FakeClock;
use bnplanner::service::ranked::{RankedAnswer, RankedService};
use common::planner::{added, beatmap, mode, updated};
use common::reading::{Stores, nominator};
use serde_json::{Value, json};

fn service(stores: &Stores) -> RankedService {
    RankedService::new(
        stores.beatmaps.clone(),
        stores.users.clone(),
        stores.tokens(),
    )
}

fn ranked(id: &str) -> Beatmap {
    Beatmap {
        status: BeatmapStatus::Ranked,
        ..beatmap(id)
    }
}

fn ids(update: &Value, field: &str) -> BTreeSet<String> {
    update[field]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| match it {
            Value::String(id) => id.clone(),
            beatmap => beatmap["i"].as_str().unwrap().to_string(),
        })
        .collect()
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|it| it.to_string()).collect()
}

fn token(update: &Value) -> String {
    update["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn should_find_every_ranked_beatmap() {
    let stores = Stores::new().await;
    stores.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    stores.user("10", "Mapper", &[]).await;
    for status in BeatmapStatus::ALL {
        stores
            .save(Beatmap {
                status: *status,
                ..beatmap(status.as_str())
            })
            .await;
    }
    stores
        .save(Beatmap {
            gamemodes: vec![
                mode(Gamemode::Osu, "5", "6"),
                mode(Gamemode::Mania, "0", "5"),
            ]
            .into(),
            date_ranked: Some(updated()),
            ..ranked("1")
        })
        .await;

    let update = service(&stores).find(None).to_json();
    assert_eq!(update["isComplete"], true);
    assert_eq!(ids(&update, "beatmaps"), set(&["Ranked", "1"]));
    let found = update["beatmaps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|it| it["i"] == "1")
        .unwrap();
    assert_eq!(
        *found,
        json!({"i": "1", "t": "Title 1", "m": "10", "r": updated().seconds(),
            "n": [{"g": "osu", "b": ["5", "6"]}, {"g": "mania", "b": ["5"]}], "a": added().seconds()})
    );
    // Unknown people have no name
    assert_eq!(update["names"], json!({"5": "BN", "10": "Mapper"}));
}

#[tokio::test]
async fn should_find_what_changed() {
    let stores = Stores::new().await;
    let service = service(&stores);
    stores.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    stores.save(ranked("1")).await;
    stores.save(ranked("2")).await;
    let first = service.find(None).to_json();
    let nothing = service.find(Some(&token(&first))).to_json();
    assert!(ids(&nothing, "beatmaps").is_empty() && ids(&nothing, "removed").is_empty());
    assert_eq!(nothing["names"], json!({}));

    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "5", "0")].into(),
            ..ranked("1")
        })
        .await;
    stores
        .save(Beatmap {
            status: BeatmapStatus::Pending,
            ..beatmap("2")
        })
        .await;
    stores.save(beatmap("3")).await;
    stores.save(ranked("4")).await;
    stores.delete("4").await;
    stores.user("6", "New", &[]).await;
    let update = service.find(Some(&token(&first))).to_json();
    assert_eq!(update["isComplete"], false);
    assert_eq!(ids(&update, "beatmaps"), set(&["1"]));
    assert_eq!(ids(&update, "removed"), set(&["2", "3", "4"]));
    assert_eq!(update["names"], json!({"5": "BN", "6": "New"}));
    assert_eq!(service.find(Some("unknown")).to_json()["isComplete"], true);
}

#[tokio::test]
async fn should_only_send_the_names_after_a_restart_when_no_ranked_beatmap_changed() {
    let stores = Stores::new().await;
    stores.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "5", "0")].into(),
            ..ranked("1")
        })
        .await;
    let before = service(&stores).find(None).to_json();

    // Another run of the backend, of which the versions start over
    let restarted = service(&stores);
    stores
        .save(Beatmap {
            status: BeatmapStatus::Pending,
            ..beatmap("2")
        })
        .await;
    let update = restarted.find(Some(&token(&before))).to_json();
    assert_eq!(update["isComplete"], false);
    assert!(ids(&update, "beatmaps").is_empty() && ids(&update, "removed").is_empty());
    assert_eq!(update["names"]["5"], "BN");
    assert!(ids(&restarted.find(Some(&token(&update))).to_json(), "beatmaps").is_empty());

    let again = service(&stores);
    stores.save(ranked("3")).await;
    let changed = again.find(Some(&token(&update))).to_json();
    assert_eq!(changed["isComplete"], true);
    assert_eq!(ids(&changed, "beatmaps"), set(&["1", "3"]));
}

#[tokio::test]
async fn should_put_everything_together_once_until_a_ranked_beatmap_changes() {
    let stores = Stores::new().await;
    let clock = Arc::new(FakeClock::frozen(jiff::Timestamp::UNIX_EPOCH));
    let kept = RankedService::with_rebuild(
        stores.beatmaps.clone(),
        stores.users.clone(),
        stores.tokens(),
        Duration::from_secs(1),
        clock.clone(),
    );
    let gzipped = |answer: RankedAnswer| match answer {
        RankedAnswer::Full(snapshot) => snapshot.gzipped().clone(),
        RankedAnswer::Update(_) => panic!("everything"),
    };
    stores.save(ranked("1")).await;
    let first = gzipped(kept.find(None));

    stores.save(ranked("3")).await;
    // Not again within a second, what changed comes with the next update
    clock.advance(Duration::from_millis(500));
    assert!(Arc::ptr_eq(&first, &gzipped(kept.find(None))));
    clock.advance(Duration::from_millis(1_500));
    let second = gzipped(kept.find(None));
    assert_eq!(
        ids(&kept.find(None).to_json(), "beatmaps"),
        set(&["1", "3"])
    );

    // Only ranked beatmaps matter
    stores
        .save(Beatmap {
            status: BeatmapStatus::Pending,
            ..beatmap("2")
        })
        .await;
    clock.advance(Duration::from_secs(8));
    assert!(Arc::ptr_eq(&second, &gzipped(kept.find(None))));
}

#[tokio::test]
async fn should_keep_the_snapshot_gzipped_with_an_etag() {
    let stores = Stores::new().await;
    // Always current, like the replay of contract/
    let service = RankedService::with_rebuild(
        stores.beatmaps.clone(),
        stores.users.clone(),
        stores.tokens(),
        Duration::ZERO,
        Arc::new(bnplanner::osu::SystemClock),
    );
    stores.save(ranked("1")).await;

    let RankedAnswer::Full(snapshot) = service.find(None) else {
        panic!("everything");
    };
    assert_eq!(&snapshot.gzipped()[..2], &[0x1f, 0x8b]);
    let json: Value = serde_json::from_slice(&snapshot.json()).unwrap();
    assert_eq!(ids(&json, "beatmaps"), set(&["1"]));
    assert!(snapshot.etag().starts_with('"') && snapshot.etag().ends_with('"'));

    // The same one as long as nothing ranked changed
    let RankedAnswer::Full(again) = service.find(None) else {
        panic!("everything");
    };
    assert_eq!(again.etag(), snapshot.etag());
    stores.save(ranked("2")).await;
    let RankedAnswer::Full(changed) = service.find(None) else {
        panic!("everything");
    };
    assert_ne!(changed.etag(), snapshot.etag());
}

#[tokio::test]
async fn should_describe_the_ranked_beatmaps_like_the_kotlin_backend() {
    let stores = Stores::new().await;
    stores
        .save(Beatmap {
            gamemodes: vec![
                mode(Gamemode::Osu, "5", "6"),
                mode(Gamemode::Mania, "0", "5"),
            ]
            .into(),
            date_ranked: Some(updated()),
            ..ranked("1")
        })
        .await;
    stores.save(ranked("2")).await;

    let update = service(&stores).find(None).to_json();
    let content = token(&update).split('/').nth(3).unwrap().to_string();
    // SHA-256 of "format 2|1|Title 1|10|1706872333|1704103200|osu:5,6;mania:5\n2|Title 2|10|null|1704103200|osu:\n",
    // the first 12 bytes
    let described = "format 2|1|Title 1|10|1706872333|1704103200|osu:5,6;mania:5\n2|Title 2|10|null|1704103200|osu:\n";
    use sha2::Digest;
    let digest = sha2::Sha256::digest(described.as_bytes());
    let expected: String = digest[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(content, expected);
}
