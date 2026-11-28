//! `UserServiceTest` of the Kotlin backend

mod common;
mod fake_osu;
mod planner;

use std::time::Duration;

use bnplanner::discord::EmbedColor;
use bnplanner::model::{Gamemode, Id, Role, User, UserGamemode};
use bnplanner::osu::OsuWait;
use planner::{Planner, Sent, id, nominator};

const TOKEN: &str = "made-up-token";

async fn force(planner: &Planner, id: &str, log: bool) -> Option<User> {
    planner
        .services
        .user_service
        .force_find_user_by_id(TOKEN, &Id::from(id), log, OsuWait::Background)
        .await
        .unwrap()
        .map(|it| (*it).clone())
}

/// A message about user 5, found on osu!
fn sent(description: &str, color: EmbedColor, name: &str) -> Sent {
    Sent::new(
        &format!("{description}\n**[{name}](https://osu.ppy.sh/users/5)**"),
        color,
        &[],
        "https://a.ppy.sh/5",
        "osu!",
        "",
    )
}

#[tokio::test]
async fn should_find_a_user_at_osu_and_save_it() {
    let planner = Planner::new().await;
    planner.osu.user(
        5,
        "BN",
        r#"[{"id":28,"identifier":"bng","name":"Beatmap Nominators","playmodes":["osu","Mania"]},
        {"id":32,"playmodes":["taiko"]},{"id":7,"playmodes":["fruits"]},
        {"id":11,"playmodes":["osu"]},{"id":16,"playmodes":null},{"id":28,"playmodes":null}]"#,
    );
    let expected = User::new(
        "5",
        "BN",
        vec![
            nominator(Gamemode::Osu),
            nominator(Gamemode::Mania),
            UserGamemode::new(Gamemode::Taiko, Role::Probation),
            UserGamemode::new(Gamemode::Fruits, Role::NominationAssessment),
        ],
    );

    assert_eq!(Some(expected.clone()), force(&planner, "5", true).await);
    assert_eq!(
        Some(expected.clone()),
        planner
            .services
            .user_service
            .find_user_by_id(&id("5"))
            .map(|it| (*it).clone())
    );
    assert_eq!(
        vec![expected],
        planner.services.users.list_stored().await.unwrap()
    );
    assert_eq!(
        sent("👤 New user, found on osu!", EmbedColor::Blue, "BN"),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_give_nat_without_a_gamemode_all_gamemodes() {
    let planner = Planner::new().await;
    planner.osu.user(5, "NAT", r#"[{"id":7,"playmodes":[]}]"#);
    planner.osu.user(6, "NAT", r#"[{"id":7,"playmodes":null}]"#);
    planner.osu.user(7, "BN", r#"[{"id":28,"playmodes":[]}]"#);
    let expected: Vec<UserGamemode> = Gamemode::ALL
        .iter()
        .map(|it| UserGamemode::new(*it, Role::NominationAssessment))
        .collect();

    assert_eq!(
        expected,
        force(&planner, "5", true).await.unwrap().gamemodes.to_vec()
    );
    assert_eq!(
        expected,
        force(&planner, "6", true).await.unwrap().gamemodes.to_vec()
    );
    assert!(
        force(&planner, "7", true)
            .await
            .unwrap()
            .gamemodes
            .is_empty()
    );
}

#[tokio::test]
async fn should_find_a_user_without_groups() {
    let planner = Planner::new().await;
    planner.osu.respond(
        "GET /api/v2/users/5?key=id",
        200,
        r#"{"id":5,"username":"Mapper"}"#,
    );
    planner.osu.respond(
        "GET /api/v2/users/6?key=id",
        200,
        r#"{"id":6,"username":"Mapper","groups":null}"#,
    );

    assert_eq!(
        Some(User::new("5", "Mapper", Vec::new())),
        force(&planner, "5", false).await
    );
    assert_eq!(
        Some(User::new("6", "Mapper", Vec::new())),
        force(&planner, "6", false).await
    );
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_save_a_user_osu_does_not_know_as_restricted() {
    let planner = Planner::new().await;
    let expected = User {
        restricted: Some(true),
        ..User::new("5", "RESTRICTED", Vec::new())
    };

    assert_eq!(Some(expected.clone()), force(&planner, "5", true).await);
    assert_eq!(
        vec![expected.clone()],
        planner.services.users.list_stored().await.unwrap()
    );
    assert_eq!(
        sent(
            "⚠️ Not found on osu!, saved as restricted",
            EmbedColor::Orange,
            "RESTRICTED"
        ),
        planner.discord.single()
    );

    // Only logged
    planner.discord.clear();
    assert_eq!(Some(expected), force(&planner, "5", false).await);
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_keep_what_is_known_about_a_user_when_osu_is_unavailable() {
    let planner = Planner::new().await;
    let user = planner.user("5", "BN", &[nominator(Gamemode::Osu)]).await;
    planner.osu.respond("GET /api/v2/users/5?key=id", 503, "");
    planner.osu.respond("GET /api/v2/users/6?key=id", 503, "");

    assert_eq!(None, force(&planner, "5", true).await);
    assert_eq!(None, force(&planner, "6", true).await);
    assert_eq!(
        vec![user.clone()],
        planner.services.users.list_stored().await.unwrap()
    );
    assert_eq!(Some(user), planner.find_user("5"));
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_leave_out_a_gamemode_the_planner_does_not_know() {
    let planner = Planner::new().await;
    planner
        .osu
        .user(5, "BN", r#"[{"id":28,"playmodes":["new-mode","osu"]}]"#);

    assert_eq!(
        vec![nominator(Gamemode::Osu)],
        force(&planner, "5", true).await.unwrap().gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_find_users_with_and_without_a_known_editor() {
    let planner = Planner::new().await;
    planner.user("99", "Editor", &[]).await;
    planner.osu.user(5, "BN", "[]");
    let users = &planner.services.user_service;
    let find = async |token: &str, id: &str| {
        users
            .force_find_user_by_id(token, &Id::from(id), true, OsuWait::Background)
            .await
            .unwrap()
            .unwrap()
            .username
            .to_string()
    };

    assert_eq!("BN", find(TOKEN, "5").await);
    assert_eq!("BN", find("unreadable", "5").await);
    assert_eq!("RESTRICTED", find(TOKEN, "6").await);
    assert_eq!("RESTRICTED", find("unreadable", "6").await);
}

#[tokio::test]
async fn should_work_without_discord() {
    // Discord turned off is the no-op client, which the services use like any other
    let planner = Planner::new().await;
    planner.osu.user(5, "BN", "[]");

    assert_eq!("BN", &*force(&planner, "5", true).await.unwrap().username);
    assert_eq!(
        "RESTRICTED",
        &*force(&planner, "6", true).await.unwrap().username
    );
}

#[tokio::test]
async fn should_save_the_modes_a_user_is_interested_in() {
    let planner = Planner::new().await;
    planner.user("99", "Mapper", &[]).await;
    let service = &planner.services.user_service;

    let expected = User {
        interests: Some(vec![Gamemode::Osu, Gamemode::Mania].into()),
        ..User::new("99", "Mapper", Vec::new())
    };
    assert_eq!(
        Some(expected.clone()),
        service
            .save_interests(&id("99"), &[Gamemode::Mania, Gamemode::Osu])
            .await
            .unwrap()
            .map(|it| (*it).clone())
    );
    assert_eq!(
        vec![expected],
        planner.services.users.list_stored().await.unwrap()
    );
    // Nothing chosen is the same as never having chosen
    assert_eq!(
        Some(User::new("99", "Mapper", Vec::new())),
        service
            .save_interests(&id("99"), &[])
            .await
            .unwrap()
            .map(|it| (*it).clone())
    );
    assert_eq!(
        vec![User::new("99", "Mapper", Vec::new())],
        planner.services.users.list_stored().await.unwrap()
    );
}

#[tokio::test]
async fn should_not_save_interests_of_an_unknown_user() {
    let planner = Planner::new().await;

    assert_eq!(
        None,
        planner
            .services
            .user_service
            .save_interests(&id("99"), &[Gamemode::Osu])
            .await
            .unwrap()
    );
    assert!(
        planner
            .services
            .users
            .list_stored()
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn should_keep_the_interests_someone_chose_while_osu_was_asked_about_them() {
    let planner = Planner::new().await;
    planner.user("5", "Old", &[]).await;
    // osu! answers slowly, someone chooses their modes meanwhile
    planner.osu.respond_slowly(
        "GET /api/v2/users/5?key=id",
        Duration::from_millis(300),
        r#"{"id":5,"username":"BN","groups":[]}"#,
    );
    let service = &planner.services.user_service;
    let choose = async |id: &str| {
        tokio::time::sleep(Duration::from_millis(100)).await;
        service
            .save_interests(&Id::from(id), &[Gamemode::Taiko])
            .await
            .unwrap();
    };

    let (found, ()) = tokio::join!(force(&planner, "5", true), choose("5"));
    assert_eq!(
        Some(User {
            interests: Some(vec![Gamemode::Taiko].into()),
            ..User::new("5", "BN", Vec::new())
        }),
        found
    );

    // Someone osu! doesn't know keeps what they chose as well, see the next test
    assert_eq!(
        Some(vec![Gamemode::Taiko].into()),
        planner.find_user("5").unwrap().interests
    );
}

#[tokio::test]
async fn should_keep_the_interests_of_a_user_when_finding_them_at_osu_again() {
    let planner = Planner::new().await;
    let save = |id: &str, interest: Gamemode| User {
        interests: Some(vec![interest].into()),
        ..User::new(id, "Old", Vec::new())
    };
    planner
        .services
        .users
        .save_user(save("5", Gamemode::Taiko))
        .await
        .unwrap();
    planner
        .services
        .users
        .save_user(save("6", Gamemode::Fruits))
        .await
        .unwrap();
    planner
        .osu
        .user(5, "BN", r#"[{"id":28,"playmodes":["osu"]}]"#);

    assert_eq!(
        Some(User {
            interests: Some(vec![Gamemode::Taiko].into()),
            ..User::new("5", "BN", vec![nominator(Gamemode::Osu)])
        }),
        force(&planner, "5", false).await
    );
    assert_eq!(
        Some(vec![Gamemode::Fruits].into()),
        force(&planner, "6", false).await.unwrap().interests
    );
    assert_eq!(
        Some(vec![Gamemode::Taiko].into()),
        planner.find_user("5").unwrap().interests
    );
}

#[tokio::test]
async fn should_find_a_user_by_id() {
    let planner = Planner::new().await;
    let user = planner.user("5", "User 5", &[]).await;
    let service = &planner.services.user_service;
    let find = |id: &str| {
        service
            .find_user_by_id(&Id::from(id))
            .map(|it| (*it).clone())
    };

    assert_eq!(Some(user), find("5"));
    assert_eq!(None, find("6"));
    assert_eq!(None, find("-1"));
    assert_eq!(None, find("-2"));
    assert_eq!(Some(User::new("0", "None", Vec::new())), find("0"));
}

#[tokio::test]
async fn should_find_many_users_at_once_quietly() {
    let planner = Planner::new().await;
    planner.user("5", "Old", &[nominator(Gamemode::Osu)]).await;
    planner
        .osu
        .user(5, "BN", r#"[{"id":28,"playmodes":["taiko"]}]"#);
    planner.osu.user(6, "Other", "[]");
    let wanted: Vec<Id> = (0..60).map(|it| Id::from(i64::from(it) + 5)).collect();

    let found = planner
        .services
        .user_service
        .force_find_users_by_ids(TOKEN, &wanted)
        .await
        .unwrap();

    assert_eq!(60, found.len());
    // osu! knows nothing of who nominated before
    assert_eq!(
        User::new(
            "5",
            "BN",
            vec![
                nominator(Gamemode::Taiko),
                UserGamemode::new(Gamemode::Osu, Role::Former)
            ]
        ),
        *found[0]
    );
    assert_eq!("Other", &*found[1].username);
    assert_eq!(Some(true), found[2].restricted);
    // In batches of 50
    assert_eq!(
        2,
        planner
            .osu
            .calls()
            .iter()
            .filter(|it| it.starts_with("GET /api/v2/users?"))
            .count()
    );
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_find_nobody_when_osu_gives_no_clear_answer_about_many() {
    let planner = Planner::new().await;
    planner
        .osu
        .respond("GET /api/v2/users?ids%5B%5D=5&ids%5B%5D=6", 500, "{}");

    let found = planner
        .services
        .user_service
        .force_find_users_by_ids(TOKEN, &planner::ids(&["5", "6"]))
        .await
        .unwrap();

    assert!(found.is_empty());
    assert!(planner.users().is_empty());
}
