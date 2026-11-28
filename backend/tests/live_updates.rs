//! `LiveUpdatesTest` of the Kotlin backend, for [`LiveUpdates`].
//!
//! Added: waiting ends with nothing after the wait, and a browser that goes away is forgotten. Changed: deleting a beatmap
//! that isn't there marks nothing (phase 1's store), so the ranked feed doesn't remove it.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use bnplanner::model::{Beatmap, BeatmapStatus, Gamemode, Id, PlannerUpdate};
use bnplanner::service::live_updates::LiveUpdates;
use bnplanner::service::planner::PlannerService;
use bnplanner::service::ranked::RankedService;
use common::planner::beatmap;
use common::reading::{Stores, nominator};
use tokio::task::JoinHandle;

/// Long enough to never answer only because it waited long enough
const LONG: Duration = Duration::from_secs(60);

struct Live {
    stores: Stores,
    service: Arc<PlannerService>,
    ranked: RankedService,
    live: LiveUpdates,
}

async fn live(wait: Duration) -> Live {
    let stores = Stores::new().await;
    let tokens = stores.tokens();
    let service = Arc::new(PlannerService::new(
        stores.beatmaps.clone(),
        stores.users.clone(),
        tokens.clone(),
    ));
    let ranked = RankedService::new(stores.beatmaps.clone(), stores.users.clone(), tokens);
    let live = LiveUpdates::new(service.clone(), &stores.beatmaps, &stores.users, wait);
    Live {
        stores,
        service,
        ranked,
        live,
    }
}

impl Live {
    fn wait(&self, since: &str) -> JoinHandle<Arc<PlannerUpdate>> {
        let live = self.live.clone();
        let since = since.to_string();
        tokio::spawn(async move { live.wait(Some(&since)).await })
    }

    /// Until it waits
    async fn waiting(&self, how_many: usize) {
        for _ in 0..1000 {
            if self.live.waiting() == how_many {
                // Past the wake-up of having started waiting
                tokio::time::sleep(Duration::from_millis(100)).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("{how_many} never waited");
    }
}

async fn answer(waiting: JoinHandle<Arc<PlannerUpdate>>) -> Arc<PlannerUpdate> {
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("an answer within 10 seconds")
        .unwrap()
}

fn ids(ids: &[Id]) -> Vec<String> {
    ids.iter().map(Id::to_string).collect()
}

fn beatmap_ids(update: &PlannerUpdate) -> Vec<String> {
    update.beatmaps.iter().map(|it| it.id.to_string()).collect()
}

fn ranked(id: &str) -> Beatmap {
    Beatmap {
        status: BeatmapStatus::Ranked,
        ..beatmap(id)
    }
}

#[tokio::test]
async fn should_answer_right_away_when_there_is_something_to_tell() {
    let it = live(LONG).await;
    it.stores.save(beatmap("1")).await;

    assert!(it.live.wait(None).await.is_complete);
    assert!(it.live.wait(Some("unknown")).await.is_complete);
    let token = it.service.find(None).token;
    it.stores
        .save(Beatmap {
            note: "changed".into(),
            ..beatmap("1")
        })
        .await;
    assert_eq!(beatmap_ids(&*it.live.wait(Some(&token)).await), vec!["1"]);
}

#[tokio::test]
async fn should_answer_once_something_changed() {
    let it = live(LONG).await;
    it.stores.save(beatmap("1")).await;
    let token = it.service.find(None).token;
    let first = it.wait(&token);
    let second = it.wait(&token);
    it.waiting(2).await;
    assert!(!first.is_finished());

    it.stores.save(ranked("1")).await;
    let first = answer(first).await;
    let second = answer(second).await;
    assert_eq!(ids(&first.removed), vec!["1"]);
    // Built once for everyone waiting since the same change
    assert!(Arc::ptr_eq(&first, &second));

    let users = it.wait(&it.service.tokens().create(None));
    it.waiting(1).await;
    it.stores.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    let names: Vec<String> = answer(users)
        .await
        .users
        .iter()
        .map(|it| it.username.to_string())
        .collect();
    assert_eq!(names, vec!["BN"]);
}

#[tokio::test]
async fn should_not_answer_when_only_something_the_planner_does_not_show_changed() {
    let it = live(LONG).await;
    it.stores.save(ranked("1")).await;
    it.stores
        .save(Beatmap {
            status: BeatmapStatus::Graved,
            ..beatmap("2")
        })
        .await;
    let token = it.service.find(None).token;
    let waiting = it.wait(&token);
    it.waiting(1).await;

    // Neither was in progress before nor after
    it.stores
        .save(Beatmap {
            note: "edited".into(),
            ..ranked("1")
        })
        .await;
    it.stores.save(ranked("2")).await;
    it.stores.delete("2").await;
    it.stores.delete("unknown").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished());
    it.stores.save(beatmap("3")).await;

    // Only the change it does show
    let update = answer(waiting).await;
    assert_eq!(beatmap_ids(&update), vec!["3"]);
    assert!(update.removed.is_empty());
    assert_eq!(
        *update,
        PlannerUpdate {
            token: update.token.clone(),
            ..it.service.find(Some(&token))
        }
    );
    // The ranked beatmaps do show those changes
    let ranked = it.ranked.find(Some(&token)).to_json();
    let ranked_ids: Vec<&str> = ranked["beatmaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["i"].as_str().unwrap())
        .collect();
    assert_eq!(ranked_ids, vec!["1"]);
    let removed: BTreeSet<&str> = ranked["removed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it.as_str().unwrap())
        .collect();
    // Deleting a beatmap that isn't there changes nothing, so isn't removed again, where the Kotlin backend sent it
    assert_eq!(removed, BTreeSet::from(["2", "3"]));
}

#[tokio::test]
async fn should_still_tell_a_beatmap_is_no_longer_in_progress_after_it_changed_again() {
    let it = live(LONG).await;
    it.stores.save(beatmap("1")).await;
    let token = it.service.find(None).token;
    it.stores.save(ranked("1")).await;
    it.stores
        .save(Beatmap {
            note: "edited".into(),
            ..ranked("1")
        })
        .await;

    assert_eq!(ids(&it.live.wait(Some(&token)).await.removed), vec!["1"]);
}

#[tokio::test]
async fn should_leave_waking_up_those_waiting_once_stopped() {
    let it = live(LONG).await;
    let token = it.service.find(None).token;
    it.live.stop();
    let waiting = it.wait(&token);
    it.waiting(1).await;

    it.stores.save(beatmap("1")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished());
    waiting.abort();
}

#[tokio::test]
async fn should_answer_with_nothing_after_waiting_long_enough() {
    let it = live(Duration::from_millis(300)).await;
    let token = it.service.find(None).token;

    let update = it.live.wait(Some(&token)).await;
    assert!(!update.is_complete);
    assert!(update.beatmaps.is_empty() && update.users.is_empty() && update.removed.is_empty());
    assert_eq!(it.live.waiting(), 0);
}

#[tokio::test]
async fn should_forget_a_browser_that_went_away() {
    let it = live(LONG).await;
    let token = it.service.find(None).token;
    let waiting = it.wait(&token);
    it.waiting(1).await;

    waiting.abort();
    let _ = waiting.await;
    assert_eq!(it.live.waiting(), 0);
}
