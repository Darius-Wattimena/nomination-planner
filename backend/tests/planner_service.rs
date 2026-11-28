//! `PlannerServiceTest` of the Kotlin backend, for [`PlannerService`] and [`FeedTokens`], and changes made at the same time.
//!
//! A change of a note is made on the store instead of through `BeatmapChanges`, which `beatmap_service.rs` tests.

mod common;
mod fake_osu;
mod planner;

use std::collections::BTreeSet;

use bnplanner::model::{
    Beatmap, BeatmapStatus, Gamemode, Id, PlannerBeatmap, PlannerMode, PlannerNominator,
    PlannerUpdate, Role, UserGamemode,
};
use bnplanner::service::planner::PlannerService;
use common::planner::{added, beatmap, mode, mode_nominated, updated};
use common::reading::{Stores, nominator};

fn service(stores: &Stores) -> PlannerService {
    PlannerService::new(
        stores.beatmaps.clone(),
        stores.users.clone(),
        stores.tokens(),
    )
}

fn user_ids(update: &PlannerUpdate) -> BTreeSet<String> {
    update
        .users
        .iter()
        .map(|it| it.osu_id.to_string())
        .collect()
}

fn beatmap_ids(update: &PlannerUpdate) -> BTreeSet<String> {
    update.beatmaps.iter().map(|it| it.id.to_string()).collect()
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|it| it.to_string()).collect()
}

#[tokio::test]
async fn should_find_everything_in_progress() {
    let stores = Stores::new().await;
    stores.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    stores.user("10", "Mapper", &[]).await;
    stores
        .save(Beatmap {
            gamemodes: vec![
                mode_nominated(Gamemode::Osu, "5", "0", true, false),
                mode(Gamemode::Taiko, "0", "5"),
                mode(Gamemode::Mania, "0", "0"),
            ]
            .into(),
            note: "note".into(),
            main_gamemodes: Some(vec![Gamemode::Osu].into()),
            ..beatmap("1")
        })
        .await;

    let update = service(&stores).find(None);
    assert!(update.is_complete);
    assert!(update.removed.is_empty());
    assert_eq!(user_ids(&update), set(&["5", "10"]));
    assert_eq!(
        update.beatmaps,
        vec![PlannerBeatmap {
            id: Id::from("1"),
            artist: "Artist 1".into(),
            title: "Title 1".into(),
            note: Some("note".into()),
            mapper: Id::from("10"),
            mapper_name: None,
            status: BeatmapStatus::Pending,
            modes: vec![
                PlannerMode {
                    mode: Gamemode::Osu,
                    by: vec![PlannerNominator {
                        user: Id::from("5"),
                        done: Some(true)
                    }],
                },
                PlannerMode {
                    mode: Gamemode::Taiko,
                    by: vec![
                        PlannerNominator {
                            user: Id::from("0"),
                            done: None
                        },
                        PlannerNominator {
                            user: Id::from("5"),
                            done: None
                        },
                    ],
                },
                PlannerMode {
                    mode: Gamemode::Mania,
                    by: vec![],
                },
            ],
            main: Some(vec![Gamemode::Osu].into()),
            added: added(),
            updated: updated(),
        }]
    );
}

#[tokio::test]
async fn should_only_find_what_is_in_progress_and_who_can_nominate() {
    let stores = Stores::new().await;
    stores.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    stores
        .user(
            "6",
            "Mapper",
            &[UserGamemode::new(Gamemode::Osu, Role::Mapper)],
        )
        .await;
    stores.user("7", "Unknown", &[]).await;
    for status in BeatmapStatus::ALL {
        stores
            .save(Beatmap {
                status: *status,
                ..beatmap(status.as_str())
            })
            .await;
    }

    let update = service(&stores).find(None);
    assert_eq!(
        beatmap_ids(&update),
        set(&[
            "Qualified",
            "Nominated",
            "Disqualified",
            "Reset",
            "Pending",
            "Unfinished"
        ])
    );
    assert_eq!(user_ids(&update), set(&["5"]));
    // Nobody knows the mapper, so there is only a name
    assert!(
        update
            .beatmaps
            .iter()
            .all(|it| it.mapper_name.as_deref() == Some("Mapper"))
    );
    assert!(update.beatmaps.iter().all(|it| it.note.is_none()));
}

#[tokio::test]
async fn should_find_what_changed() {
    let stores = Stores::new().await;
    let service = service(&stores);
    stores.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    stores.user("6", "Other", &[nominator(Gamemode::Osu)]).await;
    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "5", "0")].into(),
            ..beatmap("1")
        })
        .await;
    stores.save(beatmap("2")).await;
    let first = service.find(None);

    let nothing = service.find(Some(&first.token));
    assert!(!nothing.is_complete);
    assert_eq!(nothing.token, first.token);
    assert!(nothing.beatmaps.is_empty() && nothing.users.is_empty() && nothing.removed.is_empty());

    stores
        .beatmaps
        .modify(&Id::from("1"), |it| {
            Some(Beatmap {
                note: "changed".into(),
                ..it.clone()
            })
        })
        .await
        .unwrap();
    let changed = service.find(Some(&first.token));
    assert_eq!(beatmap_ids(&changed), set(&["1"]));
    assert_eq!(changed.beatmaps[0].note.as_deref(), Some("changed"));
    assert_eq!(user_ids(&changed), set(&["5"]));
    assert!(beatmap_ids(&service.find(Some(&changed.token))).is_empty());

    stores
        .user("6", "Renamed", &[nominator(Gamemode::Osu)])
        .await;
    let renamed = service.find(Some(&changed.token));
    let names: Vec<&str> = renamed.users.iter().map(|it| &*it.username).collect();
    assert_eq!(names, vec!["Renamed"]);
}

#[tokio::test]
async fn should_find_what_is_not_in_progress_anymore() {
    let stores = Stores::new().await;
    let service = service(&stores);
    for id in ["1", "2", "3", "4"] {
        stores.save(beatmap(id)).await;
    }
    let token = service.find(None).token;

    stores.delete("1").await;
    stores
        .save(Beatmap {
            status: BeatmapStatus::Ranked,
            ..beatmap("2")
        })
        .await;
    stores
        .save(Beatmap {
            status: BeatmapStatus::Graved,
            ..beatmap("3")
        })
        .await;
    let update = service.find(Some(&token));
    let removed: BTreeSet<String> = update.removed.iter().map(Id::to_string).collect();
    assert_eq!(removed, set(&["1", "2", "3"]));
    assert!(beatmap_ids(&update).is_empty());

    stores.save(beatmap("3")).await;
    assert_eq!(beatmap_ids(&service.find(Some(&update.token))), set(&["3"]));
}

#[tokio::test]
async fn should_find_everything_when_the_token_is_not_known() {
    let stores = Stores::new().await;
    let service = service(&stores);
    stores.save(beatmap("1")).await;
    let token = service.find(None).token;
    let run = token.split('/').next().unwrap().to_string();
    let restarted = PlannerService::new(
        stores.beatmaps.clone(),
        stores.users.clone(),
        stores.tokens(),
    );

    assert!(restarted.find(Some(&token)).is_complete);
    for unknown in [
        String::new(),
        "other/1/1".to_string(),
        format!("{run}/1"),
        format!("{run}/x/1"),
        format!("{run}/1/x"),
        format!("{run}/1/1/1/1"),
        // A token of the Kotlin backend
        "00000000-0000-0000-0000-000000000000/5/7".to_string(),
    ] {
        let update = service.find(Some(&unknown));
        assert_eq!(beatmap_ids(&update), set(&["1"]), "{unknown}");
        assert!(update.is_complete, "{unknown}");
    }
}

#[tokio::test]
async fn should_send_someone_who_changed_and_is_on_a_changed_beatmap_once() {
    let stores = Stores::new().await;
    let service = service(&stores);
    stores.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    stores.save(beatmap("1")).await;
    let token = service.find(None).token;

    stores
        .user("5", "Renamed", &[nominator(Gamemode::Osu)])
        .await;
    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "5", "0")].into(),
            ..beatmap("1")
        })
        .await;
    let update = service.find(Some(&token));
    let ids: Vec<String> = update
        .users
        .iter()
        .map(|it| it.osu_id.to_string())
        .collect();
    // The Kotlin backend sent them twice
    assert_eq!(ids, vec!["5"]);
}

// Changes at the same time

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn should_only_give_a_spot_to_one_of_many() {
    let planner = planner::Planner::new().await;
    let ids: Vec<String> = (100..=120).map(|it| it.to_string()).collect();
    for id in &ids {
        planner
            .user(id, &format!("BN {id}"), &[nominator(Gamemode::Osu)])
            .await;
    }
    planner
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "5", "0")].into(),
            ..beatmap("1")
        })
        .await;
    let start = std::sync::Arc::new(tokio::sync::Barrier::new(ids.len()));

    let tasks: Vec<_> = ids
        .iter()
        .map(|id| {
            let changes = planner.services.beatmap_changes.clone();
            let start = start.clone();
            let id = id.clone();
            tokio::spawn(async move {
                start.wait().await;
                let change = changes
                    .update_beatmap_nominator(
                        &Id::from("99"),
                        &Id::from("1"),
                        Gamemode::Osu,
                        &Id::MISSING,
                        &Id::from(id.as_str()),
                    )
                    .await
                    .unwrap();
                (id, change.beatmap().is_some())
            })
        })
        .collect();
    let mut winners = Vec::new();
    for task in tasks {
        let (id, won) = task.await.unwrap();
        if won {
            winners.push(id);
        }
    }

    assert_eq!(1, winners.len(), "{winners:?}");
    assert_eq!(
        vec![mode(Gamemode::Osu, "5", &winners[0])],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_not_lose_changes_made_at_the_same_time() {
    let planner = planner::Planner::new().await;
    planner.user("10", "Mapper", &[]).await;
    planner.save(beatmap("1")).await;
    let changes = planner.services.beatmap_changes.clone();
    let by = Id::from("99");
    let id = Id::from("1");

    let notes = {
        let (changes, by, id) = (changes.clone(), by.clone(), id.clone());
        tokio::spawn(async move {
            for it in 1..=50 {
                changes
                    .update_beatmap_note(&by, &id, &format!("note {it}"))
                    .await
                    .unwrap();
            }
        })
    };
    let nominator = {
        let (changes, by, id) = (changes.clone(), by.clone(), id.clone());
        tokio::spawn(async move {
            changes
                .update_beatmap_nominator(&by, &id, Gamemode::Osu, &Id::MISSING, &Id::from("5"))
                .await
                .unwrap();
        })
    };
    let status = tokio::spawn(async move {
        changes
            .update_beatmap_status(&by, &id, BeatmapStatus::Nominated)
            .await
            .unwrap();
    });
    for task in [notes, nominator, status] {
        task.await.unwrap();
    }

    let stored = planner.stored("1");
    assert_eq!("note 50", &*stored.note);
    assert_eq!(BeatmapStatus::Nominated, stored.status);
    assert_eq!(
        vec![mode(Gamemode::Osu, "5", "0")],
        stored.gamemodes.to_vec()
    );
}
