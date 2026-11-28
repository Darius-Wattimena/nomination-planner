//! `FormerNominatorTest` of the Kotlin backend: someone who nominated before, but has no role in that gamemode now

mod common;
mod fake_osu;
mod planner;

use bnplanner::model::{BeatmapStatus, Gamemode, Role, User, UserGamemode};
use bnplanner::osu::model::{GroupEvent, MeGroup};
use bnplanner::service::users::highest_role;
use common::planner::{beatmap, mode_nominated};
use planner::{Planner, former, ids, nominator};

fn names(users: &[std::sync::Arc<User>]) -> Vec<String> {
    users.iter().map(|it| it.osu_id.to_string()).collect()
}

#[tokio::test]
async fn should_mark_who_nominated_ranked_beatmaps_of_a_gamemode_they_have_no_role_in() {
    let planner = Planner::new().await;
    planner.user("20", "BN", &[nominator(Gamemode::Osu)]).await;
    planner.user("21", "Left", &[]).await;
    planner
        .user("22", "Already", &[former(Gamemode::Mania)])
        .await;
    let beatmaps = vec![
        bnplanner::model::Beatmap {
            gamemodes: vec![
                mode_nominated(Gamemode::Osu, "20", "21", true, true),
                mode_nominated(Gamemode::Taiko, "20", "99", true, true),
            ]
            .into(),
            status: BeatmapStatus::Ranked,
            ..beatmap("1")
        },
        bnplanner::model::Beatmap {
            gamemodes: vec![mode_nominated(Gamemode::Mania, "22", "21", true, true)].into(),
            status: BeatmapStatus::Ranked,
            ..beatmap("2")
        },
        // Only ranked beatmaps count
        bnplanner::model::Beatmap {
            gamemodes: vec![mode_nominated(Gamemode::Fruits, "21", "0", true, false)].into(),
            status: BeatmapStatus::Nominated,
            ..beatmap("3")
        },
    ];
    let service = &planner.services.user_service;

    assert_eq!(2, service.mark_former_nominators(&beatmaps).await.unwrap());

    assert_eq!(
        vec![nominator(Gamemode::Osu), former(Gamemode::Taiko)],
        planner.find_user("20").unwrap().gamemodes.to_vec()
    );
    assert_eq!(
        vec![former(Gamemode::Osu), former(Gamemode::Mania)],
        planner.find_user("21").unwrap().gamemodes.to_vec()
    );
    assert_eq!(
        vec![former(Gamemode::Mania)],
        planner.find_user("22").unwrap().gamemodes.to_vec()
    );
    // Unknown to the planner, nothing to mark
    assert_eq!(None, planner.find_user("99"));
    let mut all = names(&service.find_former_nominators(None));
    all.sort();
    assert_eq!(vec!["20", "21", "22"], all);
    // By name
    assert_eq!(
        vec!["22", "21"],
        names(&service.find_former_nominators(Some(Gamemode::Mania)))
    );
    assert_eq!(
        vec!["20"],
        names(&service.find_former_nominators(Some(Gamemode::Taiko)))
    );
    let version = planner.services.users.changes().version();
    assert_eq!(0, service.mark_former_nominators(&beatmaps).await.unwrap());
    assert_eq!(version, planner.services.users.changes().version());
}

#[tokio::test]
async fn should_only_wake_the_planner_for_former_nominators_who_are_in_a_group() {
    let planner = Planner::new().await;
    planner.user("20", "BN", &[nominator(Gamemode::Osu)]).await;
    planner.user("21", "Left", &[]).await;
    let ranked = bnplanner::model::Beatmap {
        gamemodes: vec![mode_nominated(Gamemode::Taiko, "20", "21", true, true)].into(),
        status: BeatmapStatus::Ranked,
        ..beatmap("1")
    };
    let changes = planner.services.users.changes();
    let version = changes.version();

    planner
        .services
        .user_service
        .mark_former_nominators([&ranked])
        .await
        .unwrap();

    assert_eq!(ids(&["20"]), changes.find_since(version, true));
}

#[tokio::test]
async fn should_keep_former_gamemodes_during_a_user_sync_until_they_get_a_role_in_it_again() {
    let planner = Planner::new().await;
    planner.token();
    planner
        .user(
            "20",
            "BN",
            &[former(Gamemode::Taiko), former(Gamemode::Osu)],
        )
        .await;
    planner.osu.user(
        20,
        "Back",
        &format!(r#"[{{"id":{},"playmodes":["osu"]}}]"#, MeGroup::BN),
    );

    planner
        .services
        .sync_service
        .sync_users(&ids(&["20"]), true);
    planner.services.jobs.finish().await;

    assert_eq!(
        Some(User::new(
            "20",
            "Back",
            vec![nominator(Gamemode::Osu), former(Gamemode::Taiko)]
        )),
        planner.find_user("20")
    );
}

#[tokio::test]
async fn should_replace_former_once_someone_joins_the_gamemode_again() {
    let planner = Planner::new().await;
    planner.user("20", "BN", &[former(Gamemode::Osu)]).await;
    let event = GroupEvent {
        id: 1,
        event_type: "user_add".to_owned(),
        group_id: MeGroup::BN,
        user_id: Some(20),
        user_name: Some("BN".to_owned()),
        group_name: Some("Beatmap Nominators".to_owned()),
        playmodes: Some(vec!["osu".to_owned()]),
        created_at: "2026-11-26T10:00:00Z".parse().unwrap(),
    };

    planner
        .services
        .user_service
        .apply_group_event(&event)
        .await
        .unwrap();

    assert_eq!(
        vec![nominator(Gamemode::Osu)],
        planner.find_user("20").unwrap().gamemodes.to_vec()
    );
}

#[test]
fn should_only_let_a_former_nominator_view_like_a_mapper() {
    // The permissions of each role belong to the login, which builds on this
    assert_eq!(Role::Former, highest_role([Role::Former, Role::Mapper]));
    assert_eq!(
        Role::Probation,
        highest_role([Role::Former, Role::Probation])
    );
    assert_eq!(Role::Mapper, highest_role([]));
    assert_eq!(
        Role::NominationAssessment,
        highest_role([Role::Nominator, Role::NominationAssessment, Role::Mapper])
    );
    assert_eq!(
        vec![false, true, true, true],
        [
            Role::Former,
            Role::Nominator,
            Role::Probation,
            Role::NominationAssessment
        ]
        .map(Role::can_nominate)
        .to_vec()
    );
    let _ = UserGamemode::new(Gamemode::Osu, Role::Former);
}
