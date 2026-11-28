//! The role history: the staff log of the osu! wiki and the group history of osu! (`RoleHistoryService`)

mod common;
mod fake_osu;
mod planner;

use bnplanner::model::{
    Date, Gamemode, Id, NominationGroup, RoleChange, RoleChangeKind, RoleChangeSource,
};
use bnplanner::osu::model::{GroupEvent, MeGroup};
use bnplanner::service::role_history::{STAFF_LOG, read_staff_log, to_role_change};
use planner::Planner;

fn group_event(kind: &str, group: u32, user: Option<u32>, modes: Option<&[&str]>) -> GroupEvent {
    GroupEvent {
        id: 1,
        event_type: kind.to_owned(),
        group_id: group,
        user_id: user,
        user_name: None,
        group_name: None,
        playmodes: modes.map(|it| it.iter().map(|mode| (*mode).to_owned()).collect()),
        created_at: "2026-11-24T23:51:17Z".parse().unwrap(),
    }
}

#[test]
fn should_read_the_staff_log() {
    let changes = read_staff_log(STAFF_LOG).unwrap();

    assert!(changes.len() > 1000, "{} changes", changes.len());
    assert_eq!(
        RoleChange {
            user_id: Id::from("2778"),
            username: "Zyid".into(),
            group: NominationGroup::Bat,
            kind: RoleChangeKind::Added,
            at: "2008-01-21".parse::<Date>().unwrap(),
            gamemodes: Vec::new().into(),
            source: RoleChangeSource::StaffLog,
        },
        changes[0]
    );
    assert!(
        changes
            .iter()
            .all(|it| it.source == RoleChangeSource::StaffLog)
    );
}

#[test]
fn should_leave_out_a_change_of_the_staff_log_without_a_date_it_can_read() {
    let changes = read_staff_log(
        r#"[{"userId":"1","username":"A","group":"BN","kind":"Added","at":"2014-02-30","gamemodes":["taiko","quaver"]},
            {"userId":"2","username":"B","group":"QAT","kind":"Removed","at":"2014-03-01","gamemodes":["taiko","quaver"]}]"#,
    )
    .unwrap();

    assert_eq!(1, changes.len());
    assert_eq!(Id::from("2"), changes[0].user_id);
    assert_eq!(vec![Gamemode::Taiko], changes[0].gamemodes.to_vec());
}

#[test]
fn should_turn_a_change_of_a_group_into_a_role_change() {
    let added = to_role_change(&group_event(
        "user_add_playmodes",
        MeGroup::PBN,
        Some(5),
        Some(&["osu", "quaver"]),
    ))
    .unwrap();

    assert_eq!(
        RoleChange {
            user_id: Id::from("5"),
            username: "Unknown".into(),
            group: NominationGroup::Pbn,
            kind: RoleChangeKind::Added,
            at: "2026-11-24".parse::<Date>().unwrap(),
            gamemodes: vec![Gamemode::Osu].into(),
            source: RoleChangeSource::Osu,
        },
        added
    );
    assert_eq!(
        RoleChangeKind::Removed,
        to_role_change(&group_event("user_remove", MeGroup::NAT, Some(5), None))
            .unwrap()
            .kind
    );
    // Other groups, other events and events without anybody
    assert_eq!(
        None,
        to_role_change(&group_event("user_add", 4, Some(5), None))
    );
    assert_eq!(
        None,
        to_role_change(&group_event("user_set_default", MeGroup::BN, Some(5), None))
    );
    assert_eq!(
        None,
        to_role_change(&group_event("user_add", MeGroup::BN, None, None))
    );
}

#[tokio::test]
async fn should_import_the_staff_log_and_the_group_history_of_osu_once() {
    let planner = Planner::new().await;
    let event = |id: u64, group: u32, user: u32| {
        format!(
            r#"{{"created_at":"2026-11-24T19:51:17Z","group_id":{group},"id":{id},"type":"user_add","user_id":{user},"playmodes":["osu"],"user_name":"user {user}"}}"#
        )
    };
    planner.osu.group_history(
        MeGroup::BN,
        None,
        200,
        format!(
            r#"{{"cursor_string":"older","events":[{}]}}"#,
            event(2, 28, 20)
        ),
    );
    planner.osu.group_history(
        MeGroup::BN,
        Some("older"),
        200,
        format!(
            r#"{{"cursor_string":null,"events":[{}]}}"#,
            event(1, 28, 21)
        ),
    );
    for group in [MeGroup::PBN, MeGroup::NAT] {
        planner
            .osu
            .group_history(group, None, 200, r#"{"cursor_string":"more","events":[]}"#);
    }
    let staff_log = read_staff_log(STAFF_LOG).unwrap();
    let mut unique = std::collections::HashSet::new();
    let staff_log = staff_log
        .iter()
        .filter(|it| unique.insert(it.key()))
        .count();
    let service = &planner.services.role_history;

    assert_eq!(staff_log + 2, service.import_history().await.unwrap());
    assert_eq!(staff_log + 2, service.find_all().await.unwrap().len());
    // Nothing new the second time
    assert_eq!(0, service.import_history().await.unwrap());
}
