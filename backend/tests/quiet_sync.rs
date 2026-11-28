//! Syncing with osu! when osu! reports nothing new writes nothing to MongoDB, marks nothing in the change logs and sends
//! nothing to Discord (tier 1 of the efficiency roadmap). Not in the Kotlin backend, which stores every sync.

mod common;
mod fake_osu;
mod planner;

use bnplanner::model::{Beatmap, BeatmapStatus, Gamemode};
use bnplanner::osu::model::MeGroup;
use bnplanner::tasks::{BackgroundSync, FollowBeatmapEvents, FollowGroups};
use common::seed;
use planner::{OsuBeatmap, Planner};

/// Every document of every collection, so a write of any kind shows
async fn everything(planner: &Planner) -> Vec<(String, Vec<String>)> {
    let names = planner.test.db.list_collection_names().await.unwrap();
    let mut all = Vec::new();
    for name in names {
        let mut documents: Vec<String> = seed::stored_documents(&planner.test.db, &name)
            .await
            .iter()
            .map(|it| it.to_string())
            .collect();
        documents.sort();
        all.push((name, documents));
    }
    all.sort();
    all
}

fn osu_ranked(status: BeatmapStatus) -> i32 {
    match status {
        BeatmapStatus::Qualified => 3,
        _ => 0,
    }
}

/// How osu! has a beatmap: the same names and status, the nominations of who nominated, and the gamemodes that can be the
/// main one. Only the time of its last change differs, which is all osu! reports after someone edited the beatmap on the
/// planner.
fn as_osu_has_it(beatmap: &Beatmap) -> OsuBeatmap {
    // Who nominated which gamemodes, in the order of the planner
    let mut nominations: Vec<(String, Vec<&str>)> = Vec::new();
    for mode in &beatmap.gamemodes {
        for nominator in mode.nominators.iter().filter(|it| it.has_nominated) {
            let user = nominator.nominator_id.to_string();
            match nominations.iter_mut().find(|(it, _)| *it == user) {
                Some((_, modes)) => modes.push(mode.gamemode.as_str()),
                None => nominations.push((user, vec![mode.gamemode.as_str()])),
            }
        }
    }
    let nominations: Vec<String> = nominations
        .iter()
        .map(|(user, modes)| planner::nomination(user.parse().unwrap(), modes))
        .collect();
    let summary = match &beatmap.main_gamemodes {
        Some(main) => {
            let main: Vec<String> = main.iter().map(|it| format!("\"{it}\"")).collect();
            format!(r#"{{"eligible_main_rulesets":[{}]}}"#, main.join(","))
        }
        None => "null".to_owned(),
    };
    OsuBeatmap {
        artist: beatmap.artist.to_string(),
        title: beatmap.title.to_string(),
        creator: beatmap.mapper.to_string(),
        user_id: beatmap.mapper_id.to_string().parse().unwrap(),
        ranked: osu_ranked(beatmap.status),
        nominations: planner::nominations(&nominations),
        summary,
        last_updated: "2026-11-28T12:00:00Z".to_owned(),
        // One difficulty, which decides no main gamemode
        difficulties: vec![
            beatmap
                .gamemodes
                .first()
                .map_or("osu", |it| it.gamemode.as_str()),
        ],
        ..OsuBeatmap::new(beatmap.osu_id.to_string().parse().unwrap())
    }
}

/// Syncs every beatmap in progress, as an admin asks for it and as the background sync does. Returns how many were queued.
async fn sync_all(planner: &Planner) -> usize {
    let queued = planner.services.sync_service.sync_pending_beatmaps(&[]);
    planner.services.jobs.finish().await;
    let background = BackgroundSync::new(
        planner.services.beatmaps.clone(),
        planner.services.osu_service.clone(),
        planner.services.jobs.clone(),
        100,
        planner.clock.clone(),
    );
    background.sync().await;
    planner.services.jobs.finish().await;
    queued
}

#[tokio::test]
async fn should_write_mark_and_send_nothing_when_osu_reports_nothing_new() {
    let planner = Planner::with_seed().await;
    planner.token();
    let in_progress: Vec<Beatmap> = planner
        .beatmaps()
        .into_iter()
        .filter(Beatmap::is_in_progress)
        .collect();
    assert!(in_progress.len() >= 5, "the seed has beatmaps in progress");
    for beatmap in &in_progress {
        as_osu_has_it(beatmap).respond(&planner.osu);
    }
    // The seed has beatmaps osu! can't have as they are, like a disqualified one with both nominations, which the first
    // sync changes
    sync_all(&planner).await;
    planner.osu.clear_requests();
    planner.discord.clear();
    let before = everything(&planner).await;
    let beatmaps = planner.services.beatmaps.changes().version();
    let users = planner.services.users.changes().version();

    // osu! reports nothing new since
    let queued = sync_all(&planner).await;

    assert_eq!(in_progress.len(), queued);
    let synced = planner
        .osu
        .calls()
        .iter()
        .filter(|it| it.starts_with("GET /api/v2/beatmapsets/"))
        .count();
    assert_eq!(2 * in_progress.len(), synced, "{:?}", planner.osu.calls());
    assert_eq!(before, everything(&planner).await);
    assert_eq!(beatmaps, planner.services.beatmaps.changes().version());
    assert_eq!(users, planner.services.users.changes().version());
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_write_mark_and_send_nothing_when_the_events_and_groups_of_osu_are_known_already() {
    let planner = Planner::with_seed().await;
    planner.token();
    let qualified = planner
        .beatmaps()
        .into_iter()
        .find(|it| it.status == BeatmapStatus::Qualified)
        .expect("the seed has a qualified beatmap");
    let nominator = planner
        .users()
        .into_iter()
        .find(|user| {
            user.gamemodes.iter().any(|it| {
                it.role == bnplanner::model::Role::Nominator && it.gamemode == Gamemode::Osu
            })
        })
        .expect("the seed has a nominator of osu!");
    let services = &planner.services;
    services
        .followed
        .save_last_id(FollowBeatmapEvents::NAME, 1)
        .await
        .unwrap();
    for group in FollowGroups::GROUPS {
        services
            .followed
            .save_last_id(&format!("group-history-{group}"), 1)
            .await
            .unwrap();
    }
    // osu! qualified what is qualified already
    planner.osu.beatmapset_events(
        1,
        200,
        format!(
            r#"{{"events":[{{"id":2,"type":"qualify","comment":null,"created_at":"2026-11-28T12:00:00Z","user_id":null,"beatmapset":{{"id":{}}}}}]}}"#,
            qualified.osu_id
        ),
    );
    planner.osu.beatmapset_events(2, 200, r#"{"events":[]}"#);
    // And says the nominator is in the BN, as the planner knows
    planner.osu.group_history(
        MeGroup::BN,
        None,
        200,
        format!(
            r#"{{"events":[{{"created_at":"2026-11-28T12:00:00Z","group_id":28,"id":2,"type":"user_add_playmodes","user_id":{},"user_name":"{}","playmodes":["osu"]}}]}}"#,
            nominator.osu_id, nominator.username
        ),
    );
    for group in [MeGroup::PBN, MeGroup::NAT] {
        planner
            .osu
            .group_history(group, None, 200, r#"{"events":[]}"#);
    }
    // The last events handled and the role history are all that may change
    let before: Vec<(String, Vec<String>)> = everything(&planner)
        .await
        .into_iter()
        .filter(|(name, _)| name != "followed" && name != "roleHistory")
        .collect();
    let beatmaps = services.beatmaps.changes().version();
    let users = services.users.changes().version();

    let events = FollowBeatmapEvents::new(
        services.followed.clone(),
        services.osu_service.clone(),
        services.beatmap_sync.clone(),
        services.beatmaps.clone(),
        services.jobs.clone(),
        true,
        planner.clock.clone(),
    );
    let groups = FollowGroups::new(
        services.followed.clone(),
        services.osu_client.clone(),
        services.user_service.clone(),
        services.role_history.clone(),
        planner.clock.clone(),
    );
    assert_eq!(0, events.follow().await);
    assert_eq!(0, groups.follow().await);
    services.jobs.finish().await;

    let after: Vec<(String, Vec<String>)> = everything(&planner)
        .await
        .into_iter()
        .filter(|(name, _)| name != "followed" && name != "roleHistory")
        .collect();
    assert_eq!(before, after);
    assert_eq!(beatmaps, services.beatmaps.changes().version());
    assert_eq!(users, services.users.changes().version());
    assert!(planner.discord.sent().is_empty());
    assert_eq!(
        Some(2),
        services
            .followed
            .find_last_id(FollowBeatmapEvents::NAME)
            .await
            .unwrap()
    );
}
