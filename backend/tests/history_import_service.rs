//! Importing every ranked beatmap of osu! with its nominators (`HistoryImportServiceTest`)

mod common;
mod fake_osu;
mod planner;

use std::sync::Arc;

use bnplanner::model::{
    BeatmapGamemode, BeatmapNominator, BeatmapStatus, Date, Gamemode, Id, Role, UserGamemode,
};
use bnplanner::osu::FakeClock;
use bnplanner::osu::model::MeGroup;
use bnplanner::service::history_import::{HistoryImportService, HistorySettings};
use bnplanner::store::HistoryImportStore;
use common::planner::{beatmap, mode_nominated, time};
use planner::Planner;

const SEARCH: &str = "GET /api/v2/beatmapsets/search?s=ranked&sort=ranked_asc&nsfw=true";
const TYPES: [&str; 3] = ["nominate", "nomination_reset", "disqualify"];

fn nominations_of(from: &str, until: &str, kind: &str, page: u32) -> String {
    format!(
        "GET /api/v2/beatmapsets/events?types%5B%5D={kind}&min_date={from}&max_date={until}&limit=50&page={page}"
    )
}

fn january() -> String {
    nominations_of("2014-01-01", "2014-01-31", "nominate", 1)
}

fn february() -> String {
    nominations_of("2014-02-01", "2014-02-10", "nominate", 1)
}

/// An event of osu!, each with an id of its own
struct Events {
    next: u32,
}

impl Events {
    fn new() -> Self {
        Events { next: 0 }
    }

    fn event(&mut self, set: Option<&str>, kind: &str, user: Option<&str>, at: &str) -> String {
        self.next += 1;
        let beatmapset = set
            .map(|it| format!(r#","beatmapset":{{"id":{it}}}"#))
            .unwrap_or_default();
        format!(
            r#"{{"id":{},"type":"{kind}","created_at":"{at}","user_id":{}{beatmapset}}}"#,
            self.next,
            user.unwrap_or("null")
        )
    }

    fn nominate(&mut self, set: &str, user: &str) -> String {
        self.event(Some(set), "nominate", Some(user), "2014-01-05T10:00:00Z")
    }
}

fn events(events: &[String]) -> String {
    format!(r#"{{"events":[{}]}}"#, events.join(","))
}

/// A ranked beatmap set of osu!, ranked on the first of the month of the last digit of its id
struct Set {
    id: &'static str,
    ranked: i32,
    modes: Vec<&'static str>,
    nominations: Vec<(&'static str, Option<&'static str>)>,
    main: &'static str,
    mapper: &'static str,
}

impl Set {
    fn new(id: &'static str) -> Self {
        Set {
            id,
            ranked: 1,
            modes: vec!["osu"],
            nominations: Vec::new(),
            main: "osu",
            mapper: "10",
        }
    }

    fn json(&self) -> String {
        let id = self.id;
        let difficulties: Vec<String> = self
            .modes
            .iter()
            .map(|it| {
                format!(r#"{{"total_length":100,"user_id":10,"mode":"{it}","version":"{it}"}}"#)
            })
            .collect();
        let current: Vec<String> = self
            .nominations
            .iter()
            .map(|(user, rulesets)| {
                format!(
                    r#"{{"rulesets":{},"reset":false,"user_id":{user}}}"#,
                    rulesets.unwrap_or("null")
                )
            })
            .collect();
        format!(
            r#"{{"id":{id},"artist":"Artist {id}","title":"Title {id}","creator":"Mapper {mapper}","user_id":{mapper},"ranked":{ranked},
"ranked_date":"2014-0{last}-01T00:00:00Z","last_updated":"2014-01-01T00:00:00Z","beatmaps":[{difficulties}],
"current_nominations":[{current}],"nominations_summary":{{"eligible_main_rulesets":["{main}"]}}}}"#,
            mapper = self.mapper,
            ranked = self.ranked,
            last = id.chars().last().unwrap(),
            difficulties = difficulties.join(","),
            current = current.join(","),
            main = self.main,
        )
    }
}

fn page(sets: &[&Set], cursor: Option<&str>) -> String {
    let sets: Vec<String> = sets.iter().map(|it| it.json()).collect();
    let cursor = cursor.map_or_else(|| "null".to_owned(), |it| format!("\"{it}\""));
    format!(
        r#"{{"beatmapsets":[{}],"cursor_string":{cursor}}}"#,
        sets.join(",")
    )
}

fn single() -> Set {
    Set {
        nominations: vec![("20", None), ("21", None)],
        ..Set::new("1")
    }
}

fn loved() -> Set {
    Set {
        ranked: 4,
        ..Set::new("2")
    }
}

fn taiko() -> Set {
    Set {
        modes: vec!["taiko"],
        main: "taiko",
        nominations: vec![("30", None), ("2778", None)],
        ..Set::new("4")
    }
}

fn hybrid() -> Set {
    Set {
        modes: vec!["osu", "osu", "taiko"],
        nominations: vec![("30", None), ("20", None)],
        ..Set::new("5")
    }
}

/// The planner, the fake osu! and the import
struct Test {
    planner: Planner,
    service: Arc<HistoryImportService>,
    progress: HistoryImportStore,
    clock: Arc<FakeClock>,
}

impl Test {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    async fn with(change: impl FnOnce(&mut HistorySettings)) -> Self {
        let planner = Planner::new().await;
        let osu = &planner.osu;
        osu.token("own", 86400);
        for group in MeGroup::SUPPORTED_GROUPS {
            osu.group_history(group, None, 200, r#"{"events":[]}"#);
        }
        for id in [20, 21, 30] {
            osu.user(id, &format!("BN {id}"), "[]");
        }
        for kind in TYPES {
            osu.respond(
                &nominations_of("2014-01-01", "2014-01-31", kind, 1),
                200,
                events(&[]),
            );
            osu.respond(
                &nominations_of("2014-02-01", "2014-02-10", kind, 1),
                200,
                events(&[]),
            );
        }

        let mut settings = HistorySettings {
            per_minute: 60,
            nominations_since: Date::from_ymd(2014, 1, 1).unwrap(),
            ..HistorySettings::default()
        };
        change(&mut settings);
        // No time passes, so every call to osu! after the first waits the whole second. Today is 2014-02-10.
        let clock = Arc::new(FakeClock::frozen("2014-02-10T12:00:00Z".parse().unwrap()));
        let progress = HistoryImportStore::new(&planner.test.db).await.unwrap();
        let service = Arc::new(
            HistoryImportService::new(&planner.services, progress.clone(), settings, clock.clone())
                .await
                .unwrap(),
        );
        Test {
            planner,
            service,
            progress,
            clock,
        }
    }

    fn details(&self, sets: &[&Set]) {
        for set in sets {
            self.planner.osu.respond(
                &format!("GET /api/v2/beatmapsets/{}", set.id),
                200,
                set.json(),
            );
        }
    }

    async fn set_up(&self) {
        self.planner
            .save(bnplanner::model::Beatmap {
                status: BeatmapStatus::Ranked,
                title: "Planned".into(),
                ..beatmap("3")
            })
            .await;
        let osu = &self.planner.osu;
        osu.respond(
            SEARCH,
            200,
            page(
                &[&single(), &loved(), &Set::new("3"), &taiko(), &hybrid()],
                Some("next+1="),
            ),
        );
        osu.respond(
            &format!("{SEARCH}&cursor_string=next%2B1%3D"),
            200,
            page(&[&Set::new("6")], None),
        );
        self.details(&[&single(), &loved(), &taiko(), &hybrid(), &Set::new("6")]);
    }

    async fn run(&self) {
        assert!(self.service.start());
        self.service.finish().await;
    }

    fn calls(&self) -> Vec<String> {
        self.planner.osu.calls()
    }

    fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|it| *it == call).count()
    }

    fn user_lookups(&self, id: &str) -> usize {
        self.calls()
            .iter()
            .filter(|it| it.starts_with("GET /api/v2/users?") && it.contains(&format!("={id}")))
            .count()
    }
}

fn nominated(gamemode: Gamemode, ids: &[&str], guessed: bool) -> BeatmapGamemode {
    let mut nominators: Vec<BeatmapNominator> = ids
        .iter()
        .map(|it| BeatmapNominator::new(Id::from(*it), true))
        .collect();
    while nominators.len() < 2 {
        nominators.push(BeatmapNominator::MISSING);
    }
    BeatmapGamemode {
        guessed,
        ..BeatmapGamemode::new(gamemode, nominators)
    }
}

#[tokio::test]
async fn should_import_every_ranked_beatmap_with_its_nominators_and_work_out_the_modes() {
    let test = Test::new().await;
    test.set_up().await;

    test.run().await;

    let status = test.service.find_status();
    assert_eq!(None, status.failed);
    assert_eq!(6, status.seen);
    assert_eq!(3, status.imported);
    assert!(status.done);
    assert!(!status.running);
    assert_eq!(None, status.phase);

    let planner = &test.planner;
    let single = planner.stored("1");
    assert_eq!(BeatmapStatus::Ranked, single.status);
    assert_eq!(
        vec![nominated(Gamemode::Osu, &["20", "21"], false)],
        single.gamemodes.to_vec()
    );
    assert_eq!(Some(time("2014-01-01T00:00:00Z")), single.date_ranked);
    assert_eq!(single.date_ranked, Some(single.date_added));
    // Loved, already there, or without nominators
    assert!(
        planner
            .services
            .beatmaps
            .find_by_id(&Id::from("2"))
            .is_none()
    );
    assert_eq!("Planned", &*planner.stored("3").title);
    assert!(
        planner
            .services
            .beatmaps
            .find_by_id(&Id::from("6"))
            .is_none()
    );
    assert!(!test.calls().iter().any(|it| it.ends_with("/beatmapsets/3")));

    // Who nominated which mode of the hybrid comes from their other nominations
    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &["20"], true),
            nominated(Gamemode::Taiko, &["30"], true)
        ],
        planner.stored("5").gamemodes.to_vec()
    );
    // A restricted nominator gets the name of the staff log
    let restricted = planner.find_user("2778").unwrap();
    assert_eq!("Zyid", &*restricted.username);
    assert_eq!(Some(true), restricted.restricted);
    assert_eq!("Mapper 10", &*planner.find_user("10").unwrap().username);
    // Not in a group now, so former nominators of what they nominated
    assert_eq!(
        vec![UserGamemode::new(Gamemode::Taiko, Role::Former)],
        planner.find_user("30").unwrap().gamemodes.to_vec()
    );
    // The staff log is part of the role history
    assert!(
        planner
            .services
            .role_history
            .find_all()
            .await
            .unwrap()
            .iter()
            .any(|it| it.user_id == "2778")
    );
    // Slower than the rest of the planner
    let sleeps = test.clock.sleeps();
    assert!(
        !sleeps.is_empty() && sleeps.iter().all(|it| *it == 1_000),
        "{sleeps:?}"
    );
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_ask_osu_about_a_nominator_that_was_only_seen_as_a_mapper_once() {
    let test = Test::new().await;
    test.set_up().await;
    // A BN of osu!taiko now, who mapped the first beatmap and nominated two later ones
    test.planner.osu.user(
        40,
        "BN 40",
        &format!(r#"[{{"id":{},"playmodes":["taiko"]}}]"#, MeGroup::BN),
    );
    test.details(&[
        &Set {
            mapper: "40",
            ..single()
        },
        &Set {
            nominations: vec![("40", None), ("30", None)],
            ..taiko()
        },
        &Set {
            modes: vec!["taiko"],
            main: "taiko",
            nominations: vec![("40", None), ("2778", None)],
            ..Set::new("5")
        },
    ]);

    test.run().await;

    let user = test.planner.find_user("40").unwrap();
    assert_eq!(
        vec![UserGamemode::new(Gamemode::Taiko, Role::Nominator)],
        user.gamemodes.to_vec()
    );
    assert_eq!("BN 40", &*user.username);
    assert_eq!(1, test.user_lookups("40"));
    // Restricted, also asked about only once
    assert_eq!(1, test.user_lookups("2778"));
}

#[tokio::test]
async fn should_take_who_nominated_from_the_nominations_of_osu_without_asking_about_each_beatmap_set()
 {
    let test = Test::new().await;
    test.set_up().await;
    let mut made = Events::new();
    // Deleted beatmap sets fill the first page, so a second one is read
    let mut first = vec![
        made.event(Some("1"), "nominate", Some("20"), "2014-01-02T10:00:00Z"),
        made.event(Some("1"), "nominate", Some("25"), "2014-01-02T11:00:00Z"),
        made.event(Some("1"), "nominate", Some("20"), "2014-01-04T10:00:00Z")
            .replace("}}", r#"},"comment":{"modes":["osu"]}}"#),
    ];
    for _ in 0..47 {
        first.push(made.event(None, "nominate", None, "2014-01-05T10:00:00Z"));
    }
    let osu = &test.planner.osu;
    osu.respond(&january(), 200, events(&first));
    osu.respond(
        &nominations_of("2014-01-01", "2014-01-31", "nominate", 2),
        200,
        events(&[
            made.event(Some("1"), "nominate", Some("21"), "2014-01-04T11:00:00Z"),
            made.nominate("4", "30"),
            made.nominate("4", "2778"),
            // Not ranked, of no use
            made.nominate("7", "20"),
        ]),
    );
    // Old ones have only their reason as the comment
    osu.respond(
        &nominations_of("2014-01-01", "2014-01-31", "disqualify", 1),
        200,
        events(&[made
            .event(Some("1"), "disqualify", None, "2014-01-03T10:00:00Z")
            .replace("}}", r#"},"comment":"missing hitsounds"}"#)]),
    );

    test.run().await;

    let status = test.service.find_status();
    assert_eq!(None, status.failed);
    assert_eq!(3, status.imported);
    assert_eq!(Date::from_ymd(2014, 2, 10), status.nominations_reached);
    // Only the hybrid had no nominations, and the last beatmap set none that add up
    assert_eq!(1, status.asked_about);
    let asked: Vec<String> = test
        .calls()
        .iter()
        .filter_map(|it| it.strip_prefix("GET /api/v2/beatmapsets/"))
        .filter(|it| it.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_owned)
        .collect();
    assert_eq!(vec!["5", "6"], asked);
    assert_eq!(
        vec![nominated(Gamemode::Osu, &["20", "21"], false)],
        test.planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(
        vec![nominated(Gamemode::Taiko, &["30", "2778"], false)],
        test.planner.stored("4").gamemodes.to_vec()
    );
    // Everyone of the page is asked about at once
    assert_eq!(
        1,
        test.calls()
            .iter()
            .filter(|it| it.starts_with("GET /api/v2/users?"))
            .count()
    );
    assert_eq!("Zyid", &*test.planner.find_user("2778").unwrap().username);
    assert_eq!(None, test.planner.find_user("25"));
}

#[tokio::test]
async fn should_compare_some_with_what_osu_tells_of_the_beatmap_set_which_counts_when_they_disagree()
 {
    let test = Test::with(|settings| settings.check_every = 1).await;
    test.set_up().await;
    let mut made = Events::new();
    test.planner.osu.respond(
        &january(),
        200,
        events(&[
            made.nominate("1", "20"),
            made.nominate("1", "25"),
            made.nominate("4", "30"),
            made.nominate("4", "2778"),
        ]),
    );

    test.run().await;

    let status = test.service.find_status();
    assert_eq!(2, status.checked);
    assert_eq!(1, status.disagreed);
    assert_eq!(
        vec![nominated(Gamemode::Osu, &["20", "21"], false)],
        test.planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(
        vec![nominated(Gamemode::Taiko, &["30", "2778"], false)],
        test.planner.stored("4").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_continue_reading_the_nominations_at_the_month_it_stopped() {
    let test = Test::new().await;
    test.set_up().await;
    // Asked three times before it stops
    test.planner.osu.respond(&february(), 503, "{}");

    test.run().await;
    let status = test.service.find_status();
    assert!(
        status
            .failed
            .as_deref()
            .is_some_and(|it| it.starts_with("Stopped")),
        "{status:?}"
    );
    assert_eq!(Date::from_ymd(2014, 1, 31), status.nominations_reached);
    assert!(!test.calls().iter().any(|it| it.starts_with(SEARCH)));

    test.planner.osu.respond(&february(), 200, events(&[]));
    test.run().await;

    assert!(test.service.find_status().done);
    assert_eq!(1, test.count(&january()));
    assert_eq!(4, test.count(&february()));
    assert_eq!(
        1,
        test.count(&nominations_of("2014-02-01", "2014-02-10", "disqualify", 1))
    );
}

#[tokio::test]
async fn should_continue_where_it_stopped() {
    let test = Test::new().await;
    test.set_up().await;
    let next = format!("{SEARCH}&cursor_string=next%2B1%3D");
    test.planner.osu.respond(&next, 503, "{}");

    test.run().await;
    let status = test.service.find_status();
    assert!(
        status
            .failed
            .as_deref()
            .is_some_and(|it| it.starts_with("Stopped")),
        "{status:?}"
    );
    assert_eq!(5, test.progress.find_progress().await.unwrap().seen);

    test.planner
        .osu
        .respond(&next, 200, page(&[&Set::new("6")], None));
    test.run().await;

    assert!(test.service.find_status().done);
    assert_eq!(1, test.count(SEARCH));
    assert_eq!(
        3,
        test.planner
            .beatmaps()
            .iter()
            .filter(|it| it.status == BeatmapStatus::Ranked && it.osu_id != "3")
            .count()
    );
}

#[tokio::test]
async fn should_start_a_new_search_at_the_last_day_reached_before_osu_stops_at_10_000_results() {
    let test = Test::with(|settings| settings.pages_per_search = 1).await;
    test.set_up().await;
    // The last beatmap of the first page was ranked on 2014-05-01, which is seen again and skipped
    test.planner.osu.respond(
        &format!("{SEARCH}&q=ranked%3E%3D2014-05-01"),
        200,
        page(&[&hybrid(), &Set::new("6")], None),
    );

    test.run().await;

    let status = test.service.find_status();
    assert_eq!(None, status.failed);
    assert!(status.done);
    assert!(!test.calls().iter().any(|it| it.contains("cursor_string")));
    assert_eq!(1, test.count("GET /api/v2/beatmapsets/5"));
    assert_eq!(3, status.imported);
}

#[tokio::test]
async fn should_leave_modes_corrected_by_hand_when_working_them_out_again() {
    let test = Test::new().await;
    test.set_up().await;
    test.run().await;
    let corrected = mode_nominated(Gamemode::Taiko, "20", "30", true, true);
    test.planner
        .services
        .beatmaps
        .modify(&Id::from("5"), |it| {
            Some(bnplanner::model::Beatmap {
                gamemodes: vec![corrected.clone()].into(),
                ..it.clone()
            })
        })
        .await
        .unwrap();

    assert!(test.service.start_modes());
    test.service.finish().await;

    assert_eq!(vec![corrected], test.planner.stored("5").gamemodes.to_vec());
    assert_eq!(1, test.service.find_status().guessed);
}

#[tokio::test]
async fn should_refuse_to_start_while_it_runs_and_stop_when_asked() {
    let test = Test::new().await;
    test.set_up().await;
    let held = test.service.hold().await;

    assert!(test.service.start());
    let status = test.service.find_status();
    assert!(status.running);
    assert_eq!(None, status.phase);
    assert!(!test.service.start());
    assert!(!test.service.start_modes());

    test.service.stop();
    drop(held);
    test.service.finish().await;

    let status = test.service.find_status();
    assert!(!status.running);
    assert_eq!(None, status.failed);
    assert!(!status.done);
    // Stopped before reading the nominations
    assert!(!test.calls().iter().any(|it| it.contains("/beatmapsets/")));
}

#[tokio::test]
async fn should_start_with_how_far_it_got_before() {
    let test = TestDbSeeded::new().await;
    let status = test.service.find_status();

    assert_eq!(
        serde_json::json!({
            "running": false, "seen": 120, "imported": 7, "nominationsReached": "2015-01-31", "askedAbout": 4, "checked": 2,
            "disagreed": 1, "done": false, "guessed": 0
        }),
        serde_json::to_value(&status).unwrap()
    );
}

/// The import on the seed, which has a run halfway
struct TestDbSeeded {
    service: HistoryImportService,
    _planner: Planner,
}

impl TestDbSeeded {
    async fn new() -> Self {
        let planner = Planner::with_seed().await;
        let progress = HistoryImportStore::new(&planner.test.db).await.unwrap();
        let service = HistoryImportService::new(
            &planner.services,
            progress,
            HistorySettings::default(),
            planner.clock.clone(),
        )
        .await
        .unwrap();
        TestDbSeeded {
            service,
            _planner: planner,
        }
    }
}

fn events_of(set: &str) -> String {
    format!(
        "GET /api/v2/beatmapsets/events?beatmapset_id={set}&types%5B%5D=nominate&types%5B%5D=nomination_reset&types%5B%5D=disqualify&limit=50&page=1"
    )
}

fn nomination(id: u32, user: &str, at: &str, modes: &str) -> String {
    format!(
        r#"{{"id":{id},"type":"nominate","created_at":"{at}","user_id":{user},"comment":{{"modes":{modes}}},"beatmapset":{{"id":7}}}}"#
    )
}

#[tokio::test]
async fn should_put_the_nominators_of_hybrids_right_as_osu_has_them() {
    let test = Test::new().await;
    let planner = &test.planner;
    // 30 nominated only fruits, but the planner before had them in the open spot of osu
    planner
        .user(
            "30",
            "Catch BN",
            &[
                UserGamemode::new(Gamemode::Fruits, Role::Nominator),
                UserGamemode::new(Gamemode::Osu, Role::Former),
            ],
        )
        .await;
    planner.user("20", "Catch BN 2", &[]).await;
    planner.user("40", "Standard BN", &[]).await;
    let ranked = |id: &str, gamemodes: Vec<BeatmapGamemode>| bnplanner::model::Beatmap {
        status: BeatmapStatus::Ranked,
        gamemodes: gamemodes.into(),
        ..beatmap(id)
    };
    planner
        .save(ranked(
            "7",
            vec![
                nominated(Gamemode::Fruits, &["30", "20"], false),
                nominated(Gamemode::Osu, &["40", "30"], false),
            ],
        ))
        .await;
    // Guessed, osu! didn't tell its gamemodes
    planner
        .save(ranked(
            "8",
            vec![
                nominated(Gamemode::Fruits, &["20"], true),
                nominated(Gamemode::Osu, &["20"], true),
            ],
        ))
        .await;
    planner.osu.respond(
        &events_of("7"),
        200,
        format!(
            r#"{{"events":[{},{},{}]}}"#,
            nomination(3, "40", "2026-02-22T13:15:00Z", r#"["osu"]"#),
            nomination(2, "20", "2026-02-21T11:23:27Z", r#"["fruits"]"#),
            nomination(1, "30", "2026-02-21T11:22:35Z", r#"["fruits"]"#),
        ),
    );

    assert!(test.service.start_corrections());
    test.service.finish().await;

    let status = test.service.find_status();
    assert_eq!(None, status.failed);
    assert_eq!(1, status.corrections_checked);
    assert_eq!(1, status.corrected);
    assert_eq!(1, status.former_removed);
    assert_eq!(
        vec![
            nominated(Gamemode::Fruits, &["30", "20"], false),
            nominated(Gamemode::Osu, &["40"], false),
        ],
        planner.stored("7").gamemodes.to_vec()
    );
    assert_eq!(0, test.count(&events_of("8")));
    assert_eq!(
        vec![UserGamemode::new(Gamemode::Fruits, Role::Nominator)],
        planner.find_user("30").unwrap().gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_add_the_modes_osu_has_and_let_the_nat_tell_who_nominated_them() {
    let test = Test::new().await;
    let planner = &test.planner;
    planner.user("30", "Taiko BN", &[]).await;
    planner.user("20", "Standard BN", &[]).await;
    // Kept by the planner as a catch beatmap, while osu! also has osu and taiko difficulties
    planner
        .save(bnplanner::model::Beatmap {
            status: BeatmapStatus::Ranked,
            date_ranked: Some(time("2018-05-09T00:00:00Z")),
            gamemodes: vec![nominated(Gamemode::Fruits, &["30", "20"], false)].into(),
            ..beatmap("9")
        })
        .await;
    let set = Set {
        modes: vec!["osu", "taiko", "fruits"],
        ..Set::new("9")
    };
    test.details(&[&set]);

    assert!(test.service.start_missing_modes());
    test.service.finish().await;

    let status = test.service.find_status();
    assert_eq!(None, status.failed);
    assert_eq!(1, status.modes_checked);
    assert_eq!(1, status.modes_added);
    assert_eq!(
        vec![
            nominated(Gamemode::Fruits, &["30", "20"], true),
            nominated(Gamemode::Osu, &[], true),
            nominated(Gamemode::Taiko, &[], true),
        ],
        planner.stored("9").gamemodes.to_vec()
    );
    assert_eq!(1, test.service.find_unsure().len());

    let id = Id::from("9");
    let stranger = test
        .service
        .resolve(
            &id,
            &[
                (Gamemode::Fruits, vec![]),
                (Gamemode::Osu, vec![Id::from("77")]),
                (Gamemode::Taiko, vec![]),
            ],
        )
        .await
        .unwrap();
    assert!(stranger.is_err());

    test.service
        .resolve(
            &id,
            &[
                (Gamemode::Fruits, vec![]),
                (Gamemode::Osu, vec![Id::from("20")]),
                (Gamemode::Taiko, vec![Id::from("30")]),
            ],
        )
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        vec![
            nominated(Gamemode::Fruits, &[], false),
            nominated(Gamemode::Osu, &["20"], false),
            nominated(Gamemode::Taiko, &["30"], false),
        ],
        planner.stored("9").gamemodes.to_vec()
    );
    assert!(test.service.find_unsure().is_empty());
    assert_eq!(
        vec![UserGamemode::new(Gamemode::Taiko, Role::Former)],
        planner.find_user("30").unwrap().gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_keep_the_name_the_nat_gave_a_restricted_user() {
    let test = Test::new().await;
    let users = &test.planner.services.user_service;
    test.planner
        .services
        .users
        .save_user(bnplanner::model::User {
            restricted: Some(true),
            ..bnplanner::model::User::new("50", "RESTRICTED", vec![])
        })
        .await
        .unwrap();

    assert_eq!(1, users.find_restricted().len());
    users
        .name_restricted(&Id::from("50"), "Kuron-kun")
        .await
        .unwrap()
        .unwrap();
    assert!(
        users
            .name_restricted(&Id::from("20"), "Someone")
            .await
            .unwrap()
            .is_none()
    );
    // osu! still doesn't show them
    test.planner
        .osu
        .respond("GET /api/v2/users/50?key=id", 404, "{}");
    users
        .force_find_user_by_id(
            "own",
            &Id::from("50"),
            false,
            bnplanner::osu::OsuWait::Background,
        )
        .await
        .unwrap();

    let user = test.planner.find_user("50").unwrap();
    assert_eq!("Kuron-kun", &*user.username);
    assert_eq!(Some(true), user.restricted);
}

#[tokio::test]
async fn should_fill_in_unsure_beatmaps_from_single_mode_ones_and_what_the_nat_confirms() {
    let test = Test::new().await;
    let planner = &test.planner;
    for (id, name) in [
        ("1", "Osu BAT"),
        ("2", "Catch BAT"),
        ("3", "Hybrid BAT"),
        ("4", "Unknown BAT"),
    ] {
        planner.user(id, name, &[]).await;
    }
    let ranked = |id: &str, gamemodes: Vec<BeatmapGamemode>| bnplanner::model::Beatmap {
        status: BeatmapStatus::Ranked,
        date_ranked: Some(time("2012-05-01T00:00:00Z")),
        gamemodes: gamemodes.into(),
        ..beatmap(id)
    };
    planner
        .save(ranked(
            "11",
            vec![nominated(Gamemode::Osu, &["1", "3"], false)],
        ))
        .await;
    planner
        .save(ranked(
            "12",
            vec![nominated(Gamemode::Fruits, &["2"], false)],
        ))
        .await;
    planner
        .save(ranked(
            "15",
            vec![nominated(Gamemode::Taiko, &["3"], false)],
        ))
        .await;
    planner
        .save(ranked(
            "13",
            vec![
                nominated(Gamemode::Osu, &["1", "3"], true),
                nominated(Gamemode::Taiko, &[], true),
                nominated(Gamemode::Fruits, &[], true),
            ],
        ))
        .await;
    planner
        .save(ranked(
            "14",
            vec![
                nominated(Gamemode::Osu, &["4", "1"], true),
                nominated(Gamemode::Mania, &[], true),
            ],
        ))
        .await;

    let filled = test.service.fill_in_unsure().await.unwrap();

    assert_eq!(1, filled.resolved);
    assert_eq!(1, filled.left);
    // The hybrid nominator is on both of their gamemodes
    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &["1", "3"], false),
            nominated(Gamemode::Taiko, &["3"], false),
            nominated(Gamemode::Fruits, &[], false),
        ],
        planner.stored("13").gamemodes.to_vec()
    );
    let list = test.service.find_nominator_modes().await.unwrap();
    assert_eq!(1, list.len());
    assert_eq!(
        (Id::from("4"), 1, Vec::<Gamemode>::new()),
        (
            list[0].user_id.clone(),
            list[0].beatmaps,
            list[0].gamemodes.clone()
        )
    );

    let filled = test
        .service
        .confirm_modes(&Id::from("4"), &[Gamemode::Mania])
        .await
        .unwrap();

    assert_eq!(0, filled.left);
    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &["1"], false),
            nominated(Gamemode::Mania, &["4"], false)
        ],
        planner.stored("14").gamemodes.to_vec()
    );
    assert!(
        test.service
            .find_nominator_modes()
            .await
            .unwrap()
            .is_empty()
    );
}

/// Two ranked beatmaps the NAT has to look at, of a planner on its own
async fn unsure_planner() -> Test {
    let test = Test::new().await;
    let planner = &test.planner;
    for (id, name) in [("1", "Osu BAT"), ("2", "Taiko BAT"), ("4", "Mania BAT")] {
        planner.user(id, name, &[]).await;
    }
    let ranked = |id: &str, gamemodes: Vec<BeatmapGamemode>| bnplanner::model::Beatmap {
        status: BeatmapStatus::Ranked,
        date_ranked: Some(time("2012-05-01T00:00:00Z")),
        gamemodes: gamemodes.into(),
        ..beatmap(id)
    };
    planner
        .save(ranked(
            "21",
            vec![
                nominated(Gamemode::Osu, &["1", "2"], true),
                nominated(Gamemode::Taiko, &[], true),
            ],
        ))
        .await;
    planner
        .save(ranked(
            "22",
            vec![
                nominated(Gamemode::Osu, &["4"], true),
                nominated(Gamemode::Mania, &[], true),
            ],
        ))
        .await;
    test
}

#[tokio::test]
async fn should_carry_the_corrections_of_the_nat_over_to_another_planner() {
    let here = unsure_planner().await;
    here.service
        .resolve(
            &Id::from("21"),
            &[
                (Gamemode::Osu, vec![Id::from("1")]),
                (Gamemode::Taiko, vec![Id::from("2")]),
            ],
        )
        .await
        .unwrap()
        .unwrap();
    here.service
        .confirm_modes(&Id::from("4"), &[Gamemode::Mania])
        .await
        .unwrap();
    let (confirmed, resolved) = here.service.export_corrections().await.unwrap();
    assert_eq!(1, confirmed.len());
    assert_eq!(1, resolved.len());

    let there = unsure_planner().await;
    let applied = there
        .service
        .import_corrections(&confirmed, &resolved)
        .await
        .unwrap();

    assert_eq!(
        (1, 0, 1),
        (
            applied.beatmaps,
            applied.beatmaps_skipped,
            applied.confirmed
        )
    );
    assert_eq!(0, applied.filled.left);
    assert!(there.service.find_unsure().is_empty());
    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &["1"], false),
            nominated(Gamemode::Taiko, &["2"], false),
        ],
        there.planner.stored("21").gamemodes.to_vec()
    );
    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &[], false),
            nominated(Gamemode::Mania, &["4"], false),
        ],
        there.planner.stored("22").gamemodes.to_vec()
    );

    // Doing it again leaves what is no longer unsure
    let again = there
        .service
        .import_corrections(&confirmed, &resolved)
        .await
        .unwrap();
    assert_eq!((0, 1), (again.beatmaps, again.beatmaps_skipped));
}
