//! `BeatmapFilterTest` of the Kotlin backend, for the table and count of [`BeatmapReads`], and the reading tests of
//! `BeatmapServiceTest` ("Should find a beatmap", "Should keep the place of nominators that are unknown", "Should find a
//! beatmap of an unknown mapper with the name osu gave").
//!
//! Not here: "Should find the ids of beatmaps in progress with the requested statuses" (`findPendingIds`, for the admin syncs
//! of phase 5).

mod common;

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use bnplanner::model::{
    Beatmap, BeatmapFilter, BeatmapPage, BeatmapStatus, ExposedBeatmap, ExposedBeatmapGamemode,
    ExposedBeatmapNominator, Gamemode, Id, PageLimit, User,
};
use bnplanner::service::beatmap_reads::BeatmapReads;
use bnplanner::service::profile::ProfileService;
use common::planner::{added, beatmap, mode, mode_nominated, updated};
use common::reading::Stores;

fn reads(stores: &Stores) -> BeatmapReads {
    BeatmapReads::new(
        stores.beatmaps.clone(),
        stores.users.clone(),
        stores.events.clone(),
    )
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|it| it.to_string()).collect()
}

fn filter(page: BeatmapPage) -> BeatmapFilter {
    BeatmapFilter {
        page,
        search: None,
        nominators: None,
        gamemodes: None,
    }
}

/// What the table finds, checking the count finds as many
fn find(stores: &Stores, filter: BeatmapFilter) -> BTreeSet<String> {
    let reads = reads(stores);
    let ids: BTreeSet<String> = reads
        .find_beatmaps(&filter, 1, PageLimit::Fifty)
        .iter()
        .map(|it| it.osu_id.to_string())
        .collect();
    assert_eq!(ids.len(), reads.count_beatmaps(&filter));
    ids
}

fn search(text: &str) -> BeatmapFilter {
    BeatmapFilter {
        search: Some(text.into()),
        ..filter(BeatmapPage::Pending)
    }
}

fn nominators(ids: &[&str]) -> Option<HashSet<Id>> {
    Some(ids.iter().map(|it| Id::from(*it)).collect())
}

fn gamemodes(modes: &[Gamemode]) -> Option<HashSet<Gamemode>> {
    Some(modes.iter().copied().collect())
}

fn titled(id: &str, artist: &str, title: &str, mapper: &str) -> Beatmap {
    Beatmap {
        artist: artist.into(),
        title: title.into(),
        mapper: mapper.into(),
        ..beatmap(id)
    }
}

async fn save_every_status(stores: &Stores) {
    for status in BeatmapStatus::ALL {
        stores
            .save(Beatmap {
                status: *status,
                ..beatmap(status.as_str())
            })
            .await;
    }
}

#[tokio::test]
async fn should_find_every_status_of_a_page() {
    let stores = Stores::new().await;
    save_every_status(&stores).await;

    assert_eq!(
        find(&stores, filter(BeatmapPage::Pending)),
        set(&[
            "Qualified",
            "Nominated",
            "Disqualified",
            "Reset",
            "Pending",
            "Unfinished"
        ])
    );
    assert_eq!(find(&stores, filter(BeatmapPage::Ranked)), set(&["Ranked"]));
    assert_eq!(
        find(&stores, filter(BeatmapPage::Graveyard)),
        set(&["Graved"])
    );
}

#[tokio::test]
async fn should_search_on_artist_title_and_mapper() {
    let stores = Stores::new().await;
    stores
        .save(titled("1", "Camellia", "Ghost", "Someone"))
        .await;
    stores
        .save(titled("2", "Someone", "camellia flower", "Mapper"))
        .await;
    stores.save(titled("3", "xi", "Blue", "Camellia fan")).await;

    assert_eq!(find(&stores, search("cAMELLIA")), set(&["1", "2", "3"]));
    assert_eq!(find(&stores, search("someone")), set(&["1", "2"]));
    assert_eq!(find(&stores, search("blue")), set(&["3"]));
    assert_eq!(find(&stores, search("")), set(&["1", "2", "3"]));
}

#[tokio::test]
async fn should_search_on_special_characters_literally() {
    let stores = Stores::new().await;
    for (id, title) in [
        ("1", "What? (feat. [a+b])"),
        ("2", "What feat a+b"),
        ("3", "C:\\path $1.*^|{}"),
        ("4", "どこ"),
        ("5", "ÀÉ"),
        ("6", "\\Ea.c"),
    ] {
        stores.save(titled(id, "Artist", title, "Mapper")).await;
    }

    assert_eq!(find(&stores, search("what? (feat. [A+B])")), set(&["1"]));
    assert_eq!(find(&stores, search("c:\\PATH $1.*^|{}")), set(&["3"]));
    assert_eq!(find(&stores, search(".*")), set(&["3"]));
    assert_eq!(find(&stores, search("こ")), set(&["4"]));
    assert_eq!(find(&stores, search("ÀÉ")), set(&["5"]));
    assert_eq!(find(&stores, search("àé")), set(&["5"]));
    // The end of a regex quote
    assert_eq!(find(&stores, search("\\Ea.c\\Q")), set(&[]));
    assert_eq!(find(&stores, search("\\Ea.c")), set(&["6"]));
}

#[tokio::test]
async fn should_find_on_nominators_and_gamemodes() {
    let stores = Stores::new().await;
    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "5", "6")].into(),
            ..beatmap("1")
        })
        .await;
    stores
        .save(Beatmap {
            gamemodes: vec![
                mode(Gamemode::Taiko, "6", "7"),
                mode(Gamemode::Osu, "0", "0"),
            ]
            .into(),
            ..beatmap("2")
        })
        .await;
    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Mania, "0", "8")].into(),
            ..beatmap("3")
        })
        .await;
    let by = |ids: &[&str], modes: Option<&[Gamemode]>| BeatmapFilter {
        nominators: (!ids.is_empty()).then(|| nominators(ids)).flatten(),
        gamemodes: modes.and_then(gamemodes),
        ..filter(BeatmapPage::Pending)
    };

    assert_eq!(find(&stores, by(&["5"], None)), set(&["1"]));
    assert_eq!(find(&stores, by(&["6"], None)), set(&["1", "2"]));
    assert_eq!(find(&stores, by(&["5", "8"], None)), set(&["1", "3"]));
    assert_eq!(find(&stores, by(&["0"], None)), set(&["2", "3"]));
    assert_eq!(find(&stores, by(&["9"], None)), set(&[]));
    assert_eq!(
        find(
            &stores,
            BeatmapFilter {
                nominators: Some(HashSet::new()),
                gamemodes: Some(HashSet::new()),
                ..filter(BeatmapPage::Pending)
            }
        ),
        set(&["1", "2", "3"])
    );
    assert_eq!(
        find(&stores, by(&[], Some(&[Gamemode::Osu]))),
        set(&["1", "2"])
    );
    assert_eq!(
        find(&stores, by(&[], Some(&[Gamemode::Taiko, Gamemode::Mania]))),
        set(&["2", "3"])
    );
    assert_eq!(
        find(&stores, by(&["7"], Some(&[Gamemode::Osu]))),
        set(&["2"])
    );
    assert_eq!(find(&stores, by(&[], Some(&[Gamemode::Fruits]))), set(&[]));
}

#[tokio::test]
async fn should_combine_every_filter() {
    let stores = Stores::new().await;
    let matching = Beatmap {
        gamemodes: vec![mode(Gamemode::Osu, "5", "0")].into(),
        title: "unique".into(),
        status: BeatmapStatus::Nominated,
        ..beatmap("1")
    };
    stores.save(matching.clone()).await;
    stores
        .save(Beatmap {
            osu_id: Id::from("2"),
            status: BeatmapStatus::Ranked,
            ..matching.clone()
        })
        .await;
    stores
        .save(Beatmap {
            osu_id: Id::from("3"),
            title: "other".into(),
            ..matching.clone()
        })
        .await;
    stores
        .save(Beatmap {
            osu_id: Id::from("4"),
            gamemodes: vec![mode(Gamemode::Osu, "6", "0")].into(),
            ..matching.clone()
        })
        .await;
    stores
        .save(Beatmap {
            osu_id: Id::from("5"),
            gamemodes: vec![mode(Gamemode::Mania, "5", "0")].into(),
            ..matching
        })
        .await;

    assert_eq!(
        find(
            &stores,
            BeatmapFilter {
                search: Some("UNIQ".into()),
                nominators: nominators(&["5"]),
                gamemodes: gamemodes(&[Gamemode::Osu]),
                ..filter(BeatmapPage::Pending)
            }
        ),
        set(&["1"])
    );
}

#[tokio::test]
async fn should_find_the_beatmaps_of_a_nominator_on_every_page() {
    let stores = Stores::new().await;
    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "5", "0")].into(),
            ..beatmap("1")
        })
        .await;
    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "0", "5")].into(),
            status: BeatmapStatus::Ranked,
            ..beatmap("2")
        })
        .await;
    stores
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "6", "0")].into(),
            status: BeatmapStatus::Graved,
            ..beatmap("3")
        })
        .await;
    stores
        .save(Beatmap {
            gamemodes: vec![
                mode(Gamemode::Osu, "0", "0"),
                mode(Gamemode::Mania, "5", "0"),
            ]
            .into(),
            status: BeatmapStatus::Graved,
            ..beatmap("4")
        })
        .await;

    let profile = ProfileService::new(stores.beatmaps.clone(), stores.users.clone());
    let found: BTreeSet<String> = profile
        .find_beatmaps_by_nominator(&Id::from("5"))
        .iter()
        .map(|it| it.osu_id.to_string())
        .collect();
    assert_eq!(found, set(&["1", "2", "4"]));
}

#[tokio::test]
async fn should_sort_and_limit_what_is_found() {
    let stores = Stores::new().await;
    stores.user("10", "User 10", &[]).await;
    for number in 1..=25_i64 {
        stores
            .save(Beatmap {
                date_updated: bnplanner::model::Time::from_millis(
                    updated().millis() - number * 1000,
                ),
                ..beatmap(&number.to_string())
            })
            .await;
    }

    let table: Vec<String> = reads(&stores)
        .find_beatmaps(&filter(BeatmapPage::Pending), 3, PageLimit::Ten)
        .iter()
        .map(|it| it.osu_id.to_string())
        .collect();
    assert_eq!(table, vec!["21", "22", "23", "24", "25"]);
}

#[tokio::test]
async fn should_show_beatmaps_of_unknown_mappers_with_the_name_osu_gave() {
    let stores = Stores::new().await;
    stores.user("10", "User 10", &[]).await;
    stores.save(beatmap("1")).await;
    stores
        .save(Beatmap {
            mapper_id: Id::from("unknown"),
            mapper: "Gone".into(),
            ..beatmap("2")
        })
        .await;

    let found = reads(&stores).find_beatmaps(&filter(BeatmapPage::Pending), 1, PageLimit::Fifty);
    let mapper = |id: &str| {
        found
            .iter()
            .find(|it| it.osu_id == id)
            .map(|it| it.mapper.clone())
            .unwrap()
    };
    assert_eq!(found.len(), 2);
    assert_eq!(&*mapper("1").username, "User 10");
    assert_eq!(*mapper("2"), User::new("unknown", "Gone", Vec::new()));
}

// BeatmapServiceTest

fn none() -> Arc<User> {
    Arc::new(User::new("0", "None", Vec::new()))
}

#[tokio::test]
async fn should_find_a_beatmap() {
    let stores = Stores::new().await;
    let reads = reads(&stores);
    assert!(reads.find_beatmap(&Id::from("1")).is_none());
    assert!(reads.find_exposed_beatmap(&Id::from("1")).is_none());

    let mapper = stores.user("10", "User 10", &[]).await;
    let bn = stores.user("5", "User 5", &[]).await;
    let saved = stores
        .save(Beatmap {
            gamemodes: vec![mode_nominated(Gamemode::Osu, "5", "0", true, false)].into(),
            date_ranked: Some(updated()),
            ..beatmap("1")
        })
        .await;

    assert_eq!(reads.find_beatmap(&Id::from("1")), Some(saved));
    assert_eq!(
        reads.find_exposed_beatmap(&Id::from("1")),
        Some(ExposedBeatmap {
            osu_id: Id::from("1"),
            artist: "Artist 1".into(),
            title: "Title 1".into(),
            note: "".into(),
            mapper,
            status: BeatmapStatus::Pending,
            gamemodes: vec![ExposedBeatmapGamemode {
                gamemode: Gamemode::Osu,
                nominators: vec![
                    ExposedBeatmapNominator {
                        nominator: bn,
                        has_nominated: true
                    },
                    ExposedBeatmapNominator {
                        nominator: none(),
                        has_nominated: false
                    },
                ],
                guessed: None,
            }],
            date_added: added(),
            date_updated: updated(),
            date_ranked: Some(updated()),
            main_gamemodes: None,
        })
    );
}

#[tokio::test]
async fn should_keep_the_place_of_nominators_that_are_unknown() {
    let stores = Stores::new().await;
    stores
        .save(Beatmap {
            gamemodes: vec![
                mode(Gamemode::Osu, "unknown", "-1"),
                mode(Gamemode::Taiko, "-2", "0"),
            ]
            .into(),
            ..beatmap("1")
        })
        .await;

    let found = reads(&stores).find_exposed_beatmap(&Id::from("1")).unwrap();
    let unknown = |id: &str| Arc::new(User::new(id, "Unknown", Vec::new()));
    let nominators: Vec<Vec<Arc<User>>> = found
        .gamemodes
        .iter()
        .map(|mode| {
            mode.nominators
                .iter()
                .map(|it| it.nominator.clone())
                .collect()
        })
        .collect();
    assert_eq!(
        nominators,
        vec![
            vec![unknown("unknown"), unknown("-1")],
            vec![unknown("-2"), none()]
        ]
    );
}

#[tokio::test]
async fn should_find_a_beatmap_of_an_unknown_mapper_with_the_name_osu_gave() {
    let stores = Stores::new().await;
    stores
        .save(Beatmap {
            mapper_id: Id::from("unknown"),
            mapper: "Gone".into(),
            ..beatmap("1")
        })
        .await;

    assert_eq!(
        *reads(&stores)
            .find_exposed_beatmap(&Id::from("1"))
            .unwrap()
            .mapper,
        User::new("unknown", "Gone", Vec::new())
    );
}
