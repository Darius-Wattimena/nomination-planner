//! `StoredUserDataSourceTest` of the Kotlin backend, for [`UserStore`].
//!
//! Added: saving many, saving the missing ones, what is marked for the planner, and that saving a user as they are writes and
//! marks nothing.

mod common;

use std::sync::Arc;

use bnplanner::model::{Gamemode, Id, Role, User, UserGamemode};
use bnplanner::store::UserStore;
use common::TestDb;
use common::seed::{bytes, insert_json, parse, stored_documents};
use mongodb::bson::Document;

const BN: UserGamemode = UserGamemode::new(Gamemode::Osu, Role::Nominator);
const NAT: UserGamemode = UserGamemode::new(Gamemode::Fruits, Role::NominationAssessment);

fn id(text: &str) -> Id {
    Id::from(text)
}

async fn setup() -> (TestDb, UserStore) {
    let test = TestDb::new().await;
    let users = UserStore::load(&test.db).await.unwrap();
    (test, users)
}

async fn stored(test: &TestDb) -> Vec<Vec<u8>> {
    stored_documents(&test.db, "users")
        .await
        .iter()
        .map(bytes)
        .collect()
}

fn json(text: &str) -> Vec<Vec<u8>> {
    vec![bytes(&parse(text))]
}

#[tokio::test]
async fn should_store_a_user_in_the_expected_document_shape() {
    let (test, users) = setup().await;
    users
        .save_user(User {
            restricted: Some(true),
            ..User::new("1", "BN", vec![BN, NAT])
        })
        .await
        .unwrap();

    assert_eq!(
        stored(&test).await,
        json(
            r#"{"_id": "1", "username": "BN", "gamemodes": [{"gamemode": "osu", "role": "Nominator"},
            {"gamemode": "fruits", "role": "NominationAssessment"}], "restricted": true}"#
        )
    );
}

#[tokio::test]
async fn should_store_a_missing_restriction_as_null() {
    let (test, users) = setup().await;
    users.save_user(User::new("1", "BN", vec![])).await.unwrap();

    assert_eq!(
        stored(&test).await,
        json(r#"{"_id": "1", "username": "BN", "gamemodes": [], "restricted": null}"#)
    );
}

#[tokio::test]
async fn should_store_the_modes_a_user_is_interested_in() {
    let (test, users) = setup().await;
    let user = User {
        interests: Some(vec![Gamemode::Taiko, Gamemode::Mania].into()),
        ..User::new("1", "Mapper", vec![])
    };
    users.save_user(user.clone()).await.unwrap();

    assert_eq!(
        stored(&test).await,
        json(
            r#"{"_id": "1", "username": "Mapper", "gamemodes": [], "restricted": null, "interests": ["taiko", "mania"]}"#
        )
    );
    assert_eq!(
        UserStore::load(&test.db)
            .await
            .unwrap()
            .find_user(&id("1"))
            .as_deref(),
        Some(&user)
    );
}

#[tokio::test]
async fn should_replace_a_saved_user() {
    let (_test, users) = setup().await;
    users
        .save_user(User::new("1", "Old", vec![BN]))
        .await
        .unwrap();
    users
        .save_user(User::new("1", "New", vec![NAT]))
        .await
        .unwrap();

    let new = User::new("1", "New", vec![NAT]);
    assert_eq!(users.list_stored().await.unwrap(), vec![new.clone()]);
    assert_eq!(users.find_user(&id("1")).as_deref(), Some(&new));
    assert_eq!(users.all_users(), vec![Arc::new(new)]);
}

#[tokio::test]
async fn should_load_the_stored_users_when_starting() {
    let (test, users) = setup().await;
    insert_json(
        &test.db,
        "users",
        r#"{"_id": "5", "username": "Five", "gamemodes": [{"gamemode": "mania", "role": "Probation"}]}"#,
    )
    .await;
    let expected = User::new(
        "5",
        "Five",
        vec![UserGamemode::new(Gamemode::Mania, Role::Probation)],
    );

    let restarted = UserStore::load(&test.db).await.unwrap();
    assert_eq!(restarted.find_user(&id("5")).as_deref(), Some(&expected));
    // Users are only read when starting
    assert_eq!(users.find_user(&id("5")), None);
}

#[tokio::test]
async fn should_be_safe_to_use_from_several_requests_at_once() {
    let (_test, users) = setup().await;
    for it in 0..2000 {
        users.add_in_memory_user(User::new(it, "Known", vec![BN]), true);
    }

    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..100 {
                    for user in users.all_users() {
                        assert!(users.find_user(&user.osu_id).is_some());
                    }
                }
            });
        }
        for writer in 0..4 {
            let users = &users;
            scope.spawn(move || {
                for it in 0..500 {
                    users.add_in_memory_user(
                        User::new(format!("{writer}-{it}"), "New", vec![BN]),
                        true,
                    );
                }
            });
        }
    });

    assert_eq!(users.all_users().len(), 4000);
}

// Added

#[tokio::test]
async fn should_save_many_and_mark_them_for_the_planner_or_not() {
    let (test, users) = setup().await;
    let shown: Vec<User> = (1..=600)
        .map(|it| User::new(it, "Shown", vec![BN]))
        .collect();
    users.save_all(shown, true).await.unwrap();
    let version = users.changes().version();
    users
        .save_all(vec![User::new(1000, "Hidden", vec![])], false)
        .await
        .unwrap();

    assert_eq!(stored_documents(&test.db, "users").await.len(), 601);
    assert_eq!(users.changes().find_since(0, true).len(), 600);
    assert_eq!(users.changes().find_since(version, false), [id("1000")]);
    assert_eq!(users.changes().find_since(version, true), Vec::<Id>::new());
}

#[tokio::test]
async fn should_only_save_the_missing_users() {
    let (test, users) = setup().await;
    users
        .save_user(User::new("1", "Known", vec![BN]))
        .await
        .unwrap();

    let added = users
        .save_all_missing(
            vec![
                User::new("1", "Other", vec![]),
                User::new("2", "New", vec![]),
                User::new("2", "Twice", vec![]),
            ],
            false,
        )
        .await
        .unwrap();

    assert_eq!(added, vec![Arc::new(User::new("2", "New", vec![]))]);
    assert_eq!(&*users.find_user(&id("1")).unwrap().username, "Known");
    assert_eq!(stored_documents(&test.db, "users").await.len(), 2);
}

#[tokio::test]
async fn should_not_write_or_mark_a_user_saved_as_they_are() {
    let (test, users) = setup().await;
    let user = User::new("1", "Known", vec![BN]);
    users.save_user(user.clone()).await.unwrap();
    let version = users.changes().version();
    test.db
        .collection::<Document>("users")
        .delete_many(Document::new())
        .await
        .unwrap();

    users.save_user(user.clone()).await.unwrap();
    users.save_all(vec![user.clone()], true).await.unwrap();
    let modified = users
        .modify_user(&id("1"), |current| current.cloned())
        .await
        .unwrap();

    assert_eq!(modified, Some(Arc::new(user)));
    assert_eq!(users.changes().version(), version);
    assert_eq!(stored(&test).await, Vec::<Vec<u8>>::new());
}

#[tokio::test]
async fn should_modify_a_user_or_leave_them() {
    let (_test, users) = setup().await;
    users
        .save_user(User::new("1", "Known", vec![BN]))
        .await
        .unwrap();

    let interested = users
        .modify_user(&id("1"), |current| {
            current.map(|user| User {
                interests: Some(vec![Gamemode::Mania].into()),
                ..user.clone()
            })
        })
        .await
        .unwrap();
    let unknown = users
        .modify_user(&id("2"), |current| current.cloned())
        .await
        .unwrap();

    assert_eq!(
        interested.unwrap().interests.as_deref(),
        Some(&[Gamemode::Mania][..])
    );
    assert_eq!(unknown, None);
    assert_eq!(
        users.list_stored().await.unwrap()[0].interests.as_deref(),
        Some(&[Gamemode::Mania][..])
    );
}
