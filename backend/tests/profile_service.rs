//! `ProfileServiceTest` of the Kotlin backend, for [`ProfileService`].
//!
//! Added: the index of who nominated what follows changes.

mod common;

use bnplanner::model::{
    Beatmap, BeatmapGamemode, BeatmapNominator, BeatmapStatus, Gamemode, Id,
    ProfileStatisticsPairInfo,
};
use bnplanner::service::profile::ProfileService;
use common::planner::{beatmap, mode};
use common::reading::Stores;

fn service(stores: &Stores) -> ProfileService {
    ProfileService::new(stores.beatmaps.clone(), stores.users.clone())
}

fn pair(id: &str, name: &str, pending: u32, ranked: u32, graved: u32) -> ProfileStatisticsPairInfo {
    ProfileStatisticsPairInfo {
        osu_id: Id::from(id),
        name: name.into(),
        pairing_pending: pending,
        pairing_ranked: ranked,
        pairing_graved: graved,
    }
}

fn with(id: &str, modes: Vec<BeatmapGamemode>, status: BeatmapStatus) -> Beatmap {
    Beatmap {
        gamemodes: modes.into(),
        status,
        ..beatmap(id)
    }
}

/// A gamemode with exactly these nominators
fn gamemode(nominators: &[&str]) -> BeatmapGamemode {
    BeatmapGamemode::new(
        Gamemode::Osu,
        nominators
            .iter()
            .map(|it| BeatmapNominator::new(Id::from(*it), false))
            .collect::<Vec<_>>(),
    )
}

fn pairing(service: &ProfileService, id: &str) -> Vec<ProfileStatisticsPairInfo> {
    service.get_user_pairing(&Id::from(id))
}

#[tokio::test]
async fn should_count_the_other_nominators_sorted_by_name() {
    let stores = Stores::new().await;
    stores.user("6", "Zed", &[]).await;
    stores.user("7", "Alice", &[]).await;
    for status in BeatmapStatus::ALL {
        stores
            .save(with(
                status.as_str(),
                vec![mode(Gamemode::Osu, "5", "6")],
                *status,
            ))
            .await;
    }
    stores
        .save(with(
            "2",
            vec![
                mode(Gamemode::Osu, "7", "5"),
                mode(Gamemode::Mania, "5", "6"),
            ],
            BeatmapStatus::Ranked,
        ))
        .await;
    stores
        .save(with(
            "3",
            vec![mode(Gamemode::Osu, "7", "5")],
            BeatmapStatus::Graved,
        ))
        .await;
    stores
        .save(with(
            "4",
            vec![mode(Gamemode::Osu, "7", "5")],
            BeatmapStatus::Graved,
        ))
        .await;
    // Nothing to count
    stores
        .save(with(
            "5",
            vec![
                mode(Gamemode::Osu, "6", "7"),
                mode(Gamemode::Taiko, "5", "0"),
                mode(Gamemode::Mania, "0", "5"),
            ],
            BeatmapStatus::Pending,
        ))
        .await;
    stores
        .save(with(
            "6",
            vec![mode(Gamemode::Osu, "6", "7")],
            BeatmapStatus::Pending,
        ))
        .await;

    assert_eq!(
        pairing(&service(&stores), "5"),
        vec![pair("7", "Alice", 0, 1, 2), pair("6", "Zed", 6, 2, 1)]
    );
}

#[tokio::test]
async fn should_leave_out_unknown_nominators() {
    let stores = Stores::new().await;
    stores
        .save(with(
            "1",
            vec![mode(Gamemode::Osu, "5", "unknown")],
            BeatmapStatus::Pending,
        ))
        .await;
    let service = service(&stores);

    assert!(pairing(&service, "5").is_empty());
    assert!(pairing(&service, "nobody").is_empty());
}

#[tokio::test]
async fn should_count_being_both_nominators_as_pairing_with_yourself() {
    let stores = Stores::new().await;
    stores.user("5", "Me", &[]).await;
    stores
        .save(with(
            "1",
            vec![mode(Gamemode::Osu, "5", "5")],
            BeatmapStatus::Pending,
        ))
        .await;

    assert_eq!(
        pairing(&service(&stores), "5"),
        vec![pair("5", "Me", 1, 0, 0)]
    );
}

#[tokio::test]
async fn should_have_no_pairing_for_the_missing_nominator() {
    let stores = Stores::new().await;
    stores.user("6", "Zed", &[]).await;
    stores
        .save(with(
            "1",
            vec![mode(Gamemode::Osu, "6", "0")],
            BeatmapStatus::Pending,
        ))
        .await;

    assert!(pairing(&service(&stores), "0").is_empty());
}

#[tokio::test]
async fn should_not_pair_with_anybody_on_a_single_nominator() {
    let stores = Stores::new().await;
    stores
        .save(with("1", vec![gamemode(&["5"])], BeatmapStatus::Pending))
        .await;

    assert!(pairing(&service(&stores), "5").is_empty());
}

// A mode always has two nominators, others can't be part of a pair
#[tokio::test]
async fn should_only_pair_the_first_two_nominators() {
    let stores = Stores::new().await;
    stores.user("6", "Zed", &[]).await;
    stores.user("7", "Alice", &[]).await;
    stores
        .save(with(
            "1",
            vec![gamemode(&["5", "6", "7"])],
            BeatmapStatus::Pending,
        ))
        .await;
    stores
        .save(with(
            "2",
            vec![gamemode(&["6", "7", "5"])],
            BeatmapStatus::Pending,
        ))
        .await;

    assert_eq!(
        pairing(&service(&stores), "5"),
        vec![pair("6", "Zed", 1, 0, 0)]
    );
}

#[tokio::test]
async fn should_follow_changes_of_who_nominated_what() {
    let stores = Stores::new().await;
    let service = service(&stores);
    stores.user("6", "Zed", &[]).await;
    stores
        .save(with(
            "1",
            vec![mode(Gamemode::Osu, "5", "6")],
            BeatmapStatus::Pending,
        ))
        .await;
    assert_eq!(pairing(&service, "5"), vec![pair("6", "Zed", 1, 0, 0)]);

    stores
        .save(with(
            "1",
            vec![mode(Gamemode::Osu, "5", "6")],
            BeatmapStatus::Ranked,
        ))
        .await;
    stores
        .save(with(
            "2",
            vec![mode(Gamemode::Osu, "6", "5")],
            BeatmapStatus::Pending,
        ))
        .await;
    assert_eq!(pairing(&service, "5"), vec![pair("6", "Zed", 1, 1, 0)]);

    stores.delete("1").await;
    stores
        .save(with(
            "2",
            vec![mode(Gamemode::Osu, "6", "0")],
            BeatmapStatus::Pending,
        ))
        .await;
    assert!(pairing(&service, "5").is_empty());
}
