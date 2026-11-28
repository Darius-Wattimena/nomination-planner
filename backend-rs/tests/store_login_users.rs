//! Logging in with the users of the user store, [`StoreLoginUsers`]: `forceFindUserById` of the Kotlin `UserServiceTest` for
//! someone logging in (roles from the osu! groups, interests and former gamemodes kept, restricted, osu! unavailable).
//!
//! Not here: telling the developer on Discord who logged in (`LoginServiceTest`), which waits for phase 4's Discord messages.

mod common;
mod fake_osu;

use std::sync::Arc;

use bnplanner::auth::LoginUsers;
use bnplanner::model::{Gamemode, Id, Role, User, UserGamemode};
use bnplanner::service::login_users::StoreLoginUsers;
use bnplanner::store::UserStore;
use common::TestDb;
use fake_osu::FakeOsu;

async fn setup() -> (TestDb, Arc<UserStore>, FakeOsu, StoreLoginUsers) {
    let db = TestDb::new().await;
    let users = Arc::new(UserStore::load(&db.db).await.unwrap());
    let osu = FakeOsu::start().await;
    let login = StoreLoginUsers::new(users.clone(), Arc::new(osu.client()));
    (db, users, osu, login)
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
