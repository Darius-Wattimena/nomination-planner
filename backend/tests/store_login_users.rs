//! Logging in with the users of the user store, [`StoreLoginUsers`]: `forceFindUserById` of the Kotlin `UserServiceTest` for
//! someone logging in (roles from the osu! groups, interests and former gamemodes kept, restricted, osu! unavailable).
//!
//! Also telling the developer on Discord who logged in, the Kotlin `LoginServiceTest`.

mod common;
mod fake_osu;
mod planner;

use std::sync::Arc;

use bnplanner::auth::{LoginReport, LoginUsers};
use bnplanner::discord::{self, EmbedColor};
use bnplanner::model::{Gamemode, Id, Role, User, UserGamemode};
use bnplanner::service::UserService;
use bnplanner::service::login_users::StoreLoginUsers;
use bnplanner::store::UserStore;
use common::TestDb;
use fake_osu::FakeOsu;
use planner::{RecordingDiscord, Sent};

async fn setup() -> (TestDb, Arc<UserStore>, FakeOsu, StoreLoginUsers) {
    let (db, users, osu, login, _) = setup_with_discord().await;
    (db, users, osu, login)
}

async fn setup_with_discord() -> (
    TestDb,
    Arc<UserStore>,
    FakeOsu,
    StoreLoginUsers,
    Arc<RecordingDiscord>,
) {
    let db = TestDb::new().await;
    let users = Arc::new(UserStore::load(&db.db).await.unwrap());
    let osu = FakeOsu::start().await;
    let discord = Arc::new(RecordingDiscord::default());
    let service = Arc::new(UserService::new(
        users.clone(),
        Arc::new(osu.client()),
        discord.clone(),
    ));
    let login = StoreLoginUsers::new(service, discord.clone());
    (db, users, osu, login, discord)
}

#[tokio::test]
async fn should_save_who_logs_in_with_the_roles_of_their_groups() {
    let (_db, users, osu, login) = setup().await;
    osu.respond(
        "GET /api/v2/users/5?key=id",
        200,
        r#"{"id": 5, "username": "BN", "groups": [{"id": 28, "playmodes": ["osu", "catch"]}, {"id": 7, "playmodes": []},
            {"id": 4, "playmodes": ["taiko"]}]}"#,
    );

    let user = login.save_from_osu("token", "5").await.unwrap();
    let mut expected = vec![UserGamemode::new(Gamemode::Osu, Role::Nominator)];
    expected.extend(
        Gamemode::ALL
            .iter()
            .map(|mode| UserGamemode::new(*mode, Role::NominationAssessment)),
    );
    assert_eq!(*user, User::new("5", "BN", expected));
    assert_eq!(users.find_user(&Id::from("5")), Some(user.clone()));
    assert_eq!(login.find_user("5").await, Some(user));
    assert_eq!(
        osu.requests()[0].header("authorization").as_deref(),
        Some("Bearer token")
    );
}

#[tokio::test]
async fn should_keep_interests_and_former_gamemodes() {
    let (_db, users, osu, login) = setup().await;
    users
        .save_user(User {
            interests: Some(vec![Gamemode::Mania].into()),
            ..User::new(
                "5",
                "Old name",
                vec![
                    UserGamemode::new(Gamemode::Taiko, Role::Nominator),
                    UserGamemode::new(Gamemode::Fruits, Role::Former),
                ],
            )
        })
        .await
        .unwrap();
    osu.respond(
        "GET /api/v2/users/5?key=id",
        200,
        r#"{"id": 5, "username": "New name", "groups": [{"id": 32, "playmodes": ["osu"]}]}"#,
    );

    let user = login.save_from_osu("token", "5").await.unwrap();
    assert_eq!(
        *user,
        User {
            interests: Some(vec![Gamemode::Mania].into()),
            ..User::new(
                "5",
                "New name",
                vec![
                    UserGamemode::new(Gamemode::Osu, Role::Probation),
                    UserGamemode::new(Gamemode::Taiko, Role::Former),
                    UserGamemode::new(Gamemode::Fruits, Role::Former),
                ],
            )
        }
    );
}

#[tokio::test]
async fn should_save_someone_osu_does_not_know_as_restricted() {
    let (_db, users, osu, login) = setup().await;
    osu.respond("GET /api/v2/users/5?key=id", 404, "{}");

    let user = login.save_from_osu("token", "5").await.unwrap();
    assert_eq!(
        *user,
        User {
            restricted: Some(true),
            ..User::new("5", "RESTRICTED", Vec::new())
        }
    );
    assert_eq!(users.find_user(&Id::from("5")), Some(user));
}

#[tokio::test]
async fn should_leave_what_it_knows_when_osu_is_unavailable() {
    let (_db, users, osu, login) = setup().await;
    let known = users
        .save_user(User::new("5", "Known", Vec::new()))
        .await
        .unwrap();
    osu.respond("GET /api/v2/users/5?key=id", 500, "{}");

    assert_eq!(login.save_from_osu("token", "5").await, None);
    assert_eq!(login.find_user("5").await, Some(known));
    assert_eq!(login.find_user("6").await, None);
}

// LoginServiceTest: telling the developer who logged in

/// By whoever logged in, the planner when that failed
fn login(description: &str, color: EmbedColor, user: Option<&User>) -> Sent {
    Sent {
        description: description.to_owned(),
        color,
        confidential: true,
        gamemodes: Vec::<discord::Gamemode>::new(),
        thumbnail: user.map(|it| format!("https://a.ppy.sh/{}", it.osu_id)),
        footer: Some(user.map_or_else(
            || "Nomination Planner".to_owned(),
            |it| it.username.to_string(),
        )),
        title: None,
    }
}

#[tokio::test]
async fn should_report_a_login() {
    let (_db, _users, _osu, users, discord) = setup_with_discord().await;
    let user = User::new(
        "5",
        "BN",
        vec![UserGamemode::new(Gamemode::Osu, Role::Nominator)],
    );

    users.report_login(LoginReport::LoggedIn(&user)).await;

    assert_eq!(
        login("📗 Logged in", EmbedColor::Green, Some(&user)),
        discord.single()
    );
    assert_eq!(
        discord.embeds()[0].footer.clone().unwrap().icon_url,
        Some("https://a.ppy.sh/5".to_owned())
    );
}

#[tokio::test]
async fn should_report_a_failed_login() {
    let (_db, _users, _osu, users, discord) = setup_with_discord().await;

    users
        .report_login(LoginReport::Failed("osu! refused"))
        .await;

    assert_eq!(
        vec![login(
            "📕 Logging in failed: osu! refused",
            EmbedColor::Red,
            None
        )],
        discord.sent()
    );
}

#[tokio::test]
async fn should_not_tell_discord_about_someone_logging_in_who_is_looked_up() {
    let (_db, _users, osu, users, discord) = setup_with_discord().await;
    osu.respond(
        "GET /api/v2/users/5?key=id",
        200,
        r#"{"id": 5, "username": "BN", "groups": []}"#,
    );

    users.save_from_osu("token", "5").await.unwrap();

    assert_eq!(Vec::<Sent>::new(), discord.sent());
}
