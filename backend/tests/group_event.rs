//! `GroupEventTest` of the Kotlin backend: how someone joining or leaving a group on osu! changes them on the planner, the
//! same way a user sync does

mod common;
mod fake_osu;
mod planner;

use bnplanner::discord::EmbedColor;
use bnplanner::model::{Gamemode, Role, User, UserGamemode};
use bnplanner::osu::model::{GroupEvent, MeGroup};
use common::seed;
use planner::{Planner, Sent, nominator};

pub fn event(
    kind: &str,
    group: u32,
    user: Option<u32>,
    name: Option<&str>,
    modes: Option<&[&str]>,
) -> GroupEvent {
    GroupEvent {
        id: 3718,
        event_type: kind.to_owned(),
        group_id: group,
        user_id: user,
        user_name: name.map(str::to_owned),
        group_name: (group == MeGroup::BN).then(|| "Beatmap Nominators".to_owned()),
        playmodes: modes.map(|it| it.iter().map(|mode| (*mode).to_owned()).collect()),
        created_at: "2026-11-24T19:51:17Z".parse().unwrap(),
    }
}

/// Of tilda (40) to the BN
fn bn(kind: &str, modes: Option<&[&str]>) -> GroupEvent {
    event(kind, MeGroup::BN, Some(40), Some("tilda"), modes)
}

fn gamemodes(role: Role, gamemodes: &[Gamemode]) -> Vec<UserGamemode> {
    gamemodes
        .iter()
        .map(|it| UserGamemode::new(*it, role))
        .collect()
}

/// A message about tilda (40), from osu!'s group history
fn message(text: &str, color: EmbedColor) -> Sent {
    Sent::new(
        &format!("{text}\n**[tilda](https://osu.ppy.sh/users/40)**"),
        color,
        &[],
        "https://a.ppy.sh/40",
        "osu!",
        "",
    )
}

async fn apply(planner: &Planner, event: GroupEvent) -> Option<User> {
    planner
        .services
        .user_service
        .apply_group_event(&event)
        .await
        .unwrap()
        .map(|it| (*it).clone())
}

#[tokio::test]
async fn should_add_someone_the_planner_does_not_know_yet() {
    let planner = Planner::new().await;

    let added = apply(&planner, bn("user_add", Some(&["osu"]))).await;

    let expected = User::new("40", "tilda", gamemodes(Role::Nominator, &[Gamemode::Osu]));
    assert_eq!(Some(expected.clone()), added);
    assert_eq!(Some(expected), planner.find_user("40"));
    assert_eq!(
        vec![seed::parse(
            r#"{"_id":"40","username":"tilda","gamemodes":[{"gamemode":"osu","role":"Nominator"}],"restricted":null}"#
        )],
        seed::stored_documents(&planner.test.db, "users").await
    );
    assert_eq!(
        message(
            "✅ Joined Beatmap Nominators <:mode_osu:1>",
            EmbedColor::Green
        ),
        planner.discord.single()
    );
    assert!(planner.osu.calls().is_empty());
}

#[tokio::test]
async fn should_replace_the_gamemodes_of_the_group_only_keeping_the_other_groups_like_a_user_sync()
{
    let planner = Planner::new().await;
    planner
        .user(
            "40",
            "old name",
            &[
                nominator(Gamemode::Osu),
                nominator(Gamemode::Taiko),
                UserGamemode::new(Gamemode::Mania, Role::NominationAssessment),
                // Not a group, which a user sync leaves out as well
                UserGamemode::new(Gamemode::Osu, Role::Mapper),
            ],
        )
        .await;

    apply(&planner, bn("user_add", Some(&["taiko", "fruits"]))).await;

    let mut expected = gamemodes(Role::NominationAssessment, &[Gamemode::Mania]);
    expected.extend(gamemodes(
        Role::Nominator,
        &[Gamemode::Taiko, Gamemode::Fruits],
    ));
    // No longer a nominator of osu!
    expected.extend(gamemodes(Role::Former, &[Gamemode::Osu]));
    assert_eq!(
        Some(User::new("40", "tilda", expected)),
        planner.find_user("40")
    );
    assert_eq!(
        message(
            "✅ Joined Beatmap Nominators <:mode_catch:3>\n❌ Left Beatmap Nominators <:mode_osu:1>",
            EmbedColor::Orange
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_give_a_nat_member_without_a_gamemode_all_of_them() {
    let planner = Planner::new().await;
    let mut nat = event("user_add", MeGroup::NAT, Some(40), Some("tilda"), None);
    nat.group_name = Some("Nomination Assessment Team".to_owned());

    apply(&planner, nat).await;

    assert_eq!(
        gamemodes(Role::NominationAssessment, Gamemode::ALL),
        planner.find_user("40").unwrap().gamemodes.to_vec()
    );
    assert_eq!(
        message(
            "✅ Joined Nomination Assessment Team <:mode_osu:1> <:mode_taiko:2> <:mode_catch:3> <:mode_mania:4>",
            EmbedColor::Green
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_give_a_nat_member_their_own_gamemodes() {
    let planner = Planner::new().await;

    apply(
        &planner,
        event(
            "user_add",
            MeGroup::NAT,
            Some(40),
            Some("tilda"),
            Some(&["mania"]),
        ),
    )
    .await;

    assert_eq!(
        gamemodes(Role::NominationAssessment, &[Gamemode::Mania]),
        planner.find_user("40").unwrap().gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_remove_someone_from_a_group_keeping_the_other_groups_as_a_former_nominator() {
    let planner = Planner::new().await;
    planner
        .user(
            "40",
            "tilda",
            &[
                nominator(Gamemode::Osu),
                UserGamemode::new(Gamemode::Osu, Role::NominationAssessment),
            ],
        )
        .await;

    apply(&planner, bn("user_remove", None)).await;
    apply(
        &planner,
        event("user_remove", MeGroup::NAT, Some(40), Some("tilda"), None),
    )
    .await;

    assert_eq!(
        gamemodes(Role::Former, &[Gamemode::Osu]),
        planner.find_user("40").unwrap().gamemodes.to_vec()
    );
    assert_eq!(
        vec![
            message("❌ Left Beatmap Nominators <:mode_osu:1>", EmbedColor::Red),
            message(
                &format!("❌ Left {} <:mode_osu:1>", MeGroup::NAT),
                EmbedColor::Red
            ),
        ],
        planner.discord.sent()
    );
}

#[tokio::test]
async fn should_follow_a_change_of_gamemodes() {
    let planner = Planner::new().await;
    planner
        .user("40", "tilda", &[nominator(Gamemode::Osu)])
        .await;

    apply(&planner, bn("user_add_playmodes", Some(&["mania"]))).await;
    apply(&planner, bn("user_remove_playmodes", Some(&["osu"]))).await;

    let mut expected = gamemodes(Role::Nominator, &[Gamemode::Mania]);
    expected.extend(gamemodes(Role::Former, &[Gamemode::Osu]));
    assert_eq!(
        expected,
        planner.find_user("40").unwrap().gamemodes.to_vec()
    );
    assert_eq!(
        vec![
            message(
                "✅ Joined Beatmap Nominators <:mode_mania:4>",
                EmbedColor::Green
            ),
            message("❌ Left Beatmap Nominators <:mode_osu:1>", EmbedColor::Red),
        ],
        planner.discord.sent()
    );
}

#[tokio::test]
async fn should_no_longer_see_someone_as_restricted_once_they_join_but_keep_it_when_they_leave() {
    let planner = Planner::new().await;
    let restricted = |id: &str| User {
        restricted: Some(true),
        ..User::new(id, "RESTRICTED", Vec::new())
    };
    planner
        .services
        .users
        .save_user(restricted("40"))
        .await
        .unwrap();
    planner
        .services
        .users
        .save_user(restricted("41"))
        .await
        .unwrap();

    apply(&planner, bn("user_add", Some(&["osu"]))).await;
    assert_eq!(
        None,
        apply(
            &planner,
            event("user_remove", MeGroup::BN, Some(41), None, None)
        )
        .await
    );

    assert_eq!(
        Some(User::new(
            "40",
            "tilda",
            gamemodes(Role::Nominator, &[Gamemode::Osu])
        )),
        planner.find_user("40")
    );
    assert_eq!(Some(restricted("41")), planner.find_user("41"));
    assert_eq!(
        message(
            "✅ Joined Beatmap Nominators <:mode_osu:1>",
            EmbedColor::Green
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_only_change_the_name_when_that_is_all_that_changed() {
    let planner = Planner::new().await;
    planner
        .user("40", "old name", &[nominator(Gamemode::Osu)])
        .await;

    apply(&planner, bn("user_add", Some(&["osu"]))).await;

    assert_eq!("tilda", &*planner.find_user("40").unwrap().username);
    assert_eq!(
        message("🔁 Updated in Beatmap Nominators", EmbedColor::Green),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_change_nothing_when_osu_tells_what_is_known_already_in_any_order() {
    let planner = Planner::new().await;
    let known = planner
        .user(
            "40",
            "tilda",
            &[nominator(Gamemode::Taiko), nominator(Gamemode::Osu)],
        )
        .await;
    let version = planner.services.users.changes().version();

    assert_eq!(
        None,
        apply(&planner, bn("user_add", Some(&["osu", "taiko"]))).await
    );
    assert_eq!(
        None,
        apply(&planner, bn("user_add_playmodes", Some(&["osu", "quaver"]))).await
    );
    assert_eq!(Some(known), planner.find_user("40"));
    assert!(planner.discord.sent().is_empty());
    assert_eq!(version, planner.services.users.changes().version());
}

#[tokio::test]
async fn should_call_someone_unknown_without_a_name_unknown() {
    let planner = Planner::new().await;

    apply(
        &planner,
        event("user_add", MeGroup::BN, Some(40), None, Some(&["osu"])),
    )
    .await;

    assert_eq!("Unknown", &*planner.find_user("40").unwrap().username);
}

#[tokio::test]
async fn should_ignore_other_groups_other_events_and_events_without_anybody() {
    let planner = Planner::new().await;

    assert_eq!(
        None,
        apply(
            &planner,
            event("user_add", 4, Some(40), Some("tilda"), Some(&["osu"]))
        )
        .await
    );
    assert_eq!(None, apply(&planner, bn("user_set_default", None)).await);
    assert_eq!(
        None,
        apply(
            &planner,
            event("user_add", MeGroup::BN, None, Some("tilda"), Some(&["osu"]))
        )
        .await
    );
    // Someone unknown who isn't in the group has nothing to remember
    assert_eq!(None, apply(&planner, bn("user_remove", None)).await);
    assert_eq!(
        None,
        apply(&planner, bn("user_remove_playmodes", Some(&["osu"]))).await
    );
    assert!(planner.users().is_empty());
}

#[tokio::test]
async fn should_work_without_discord() {
    let planner = Planner::new().await;

    assert_eq!(
        "tilda",
        &*apply(&planner, bn("user_add", Some(&["osu"])))
            .await
            .unwrap()
            .username
    );
}
