//! `ModeGuesserTest` of the Kotlin backend

mod common;

use bnplanner::model::{
    Beatmap, BeatmapGamemode, BeatmapNominator, BeatmapStatus, Date, Gamemode, Id, NominationGroup,
    RoleChange, RoleChangeKind, RoleChangeSource,
};
use bnplanner::service::mode_guesser::{assign, find_votes};
use bnplanner::store::HistoryGuess;
use common::planner::{beatmap, mode_nominated, time};

fn ranked(id: &str, year: i32, gamemodes: Vec<BeatmapGamemode>) -> Beatmap {
    Beatmap {
        gamemodes: gamemodes.into(),
        status: BeatmapStatus::Ranked,
        date_ranked: Some(time(&format!("{year}-06-01T00:00:00Z"))),
        ..beatmap(id)
    }
}

/// Who usually nominated what, from single-mode beatmaps of the same year
fn history() -> Vec<Beatmap> {
    vec![
        ranked(
            "101",
            2014,
            vec![mode_nominated(Gamemode::Osu, "1", "2", true, true)],
        ),
        ranked(
            "102",
            2014,
            vec![mode_nominated(Gamemode::Taiko, "3", "4", true, true)],
        ),
        ranked(
            "103",
            2014,
            vec![mode_nominated(Gamemode::Osu, "1", "5", true, true)],
        ),
        ranked(
            "104",
            2014,
            vec![mode_nominated(Gamemode::Taiko, "3", "6", true, true)],
        ),
    ]
}

fn guess_of(unknown: &[&str], main: Gamemode, year: i32) -> HistoryGuess {
    HistoryGuess {
        beatmap_id: Id::from("1"),
        modes: vec![Gamemode::Osu, Gamemode::Taiko],
        main,
        certain: Vec::new(),
        unknown: unknown.iter().map(|it| Id::from(*it)).collect(),
        year,
    }
}

fn guess(unknown: &[&str]) -> HistoryGuess {
    guess_of(unknown, Gamemode::Osu, 2014)
}

fn nominated(gamemode: Gamemode, ids: &[&str]) -> BeatmapGamemode {
    let mut nominators: Vec<BeatmapNominator> = ids
        .iter()
        .map(|it| BeatmapNominator::new(Id::from(*it), true))
        .collect();
    while nominators.len() < 2 {
        nominators.push(BeatmapNominator::MISSING);
    }
    BeatmapGamemode {
        guessed: true,
        ..BeatmapGamemode::new(gamemode, nominators)
    }
}

fn assign_with(guess: HistoryGuess, roles: &[RoleChange]) -> Vec<BeatmapGamemode> {
    let history = history();
    let votes = find_votes(&history, std::slice::from_ref(&guess), roles);
    assign(&guess, &votes)
}

#[test]
fn should_place_two_nominators_of_each_mode_like_the_first_hybrid_rules() {
    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &["1", "2"]),
            nominated(Gamemode::Taiko, &["3", "4"])
        ],
        assign_with(guess(&["3", "1", "2", "4"]), &[])
    );
}

#[test]
fn should_place_one_nominator_of_the_main_mode_and_one_of_the_other_mode_like_the_later_hybrid_rules()
 {
    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &["5"]),
            nominated(Gamemode::Taiko, &["6"])
        ],
        assign_with(guess(&["6", "5"]), &[])
    );
}

#[test]
fn should_keep_three_nominators_of_the_main_mode_together_like_old_beatmaps() {
    assert_eq!(
        vec![nominated(Gamemode::Osu, &["1", "2", "5"])],
        assign_with(guess(&["1", "2", "5"]), &[])
    );
}

#[test]
fn should_give_the_main_mode_to_someone_without_any_clues() {
    assert_eq!(
        vec![nominated(Gamemode::Taiko, &["3", "99"])],
        assign_with(guess_of(&["3", "99"], Gamemode::Taiko, 2014), &[])
    );
    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &["99"]),
            nominated(Gamemode::Taiko, &["3"])
        ],
        assign_with(guess(&["3", "99"]), &[])
    );
}

#[test]
fn should_prefer_what_someone_nominated_around_that_time() {
    let mut switched = history();
    switched.push(ranked(
        "105",
        2020,
        vec![mode_nominated(Gamemode::Osu, "3", "7", true, true)],
    ));

    let votes = find_votes(&switched, &[], &[]);

    assert_eq!(
        vec![nominated(Gamemode::Taiko, &["3"])],
        assign(&guess(&["3"]), &votes)
    );
    assert_eq!(
        vec![nominated(Gamemode::Osu, &["3"])],
        assign(&guess_of(&["3"], Gamemode::Osu, 2020), &votes)
    );
}

#[test]
fn should_use_the_modes_the_role_history_knows() {
    let role = RoleChange {
        user_id: Id::from("99"),
        username: "Taiko BAT".into(),
        group: NominationGroup::Bat,
        kind: RoleChangeKind::Added,
        at: "2013-08-01".parse::<Date>().unwrap(),
        gamemodes: vec![Gamemode::Taiko].into(),
        source: RoleChangeSource::StaffLog,
    };

    assert_eq!(
        vec![nominated(Gamemode::Taiko, &["99"])],
        assign_with(guess(&["99"]), &[role])
    );
}

#[test]
fn should_keep_what_osu_knows() {
    let known = HistoryGuess {
        beatmap_id: Id::from("1"),
        modes: vec![Gamemode::Osu, Gamemode::Mania],
        main: Gamemode::Osu,
        certain: vec![(Id::from("3"), vec![Gamemode::Mania])],
        unknown: vec![Id::from("1")],
        year: 2014,
    };

    assert_eq!(
        vec![
            nominated(Gamemode::Osu, &["1"]),
            nominated(Gamemode::Mania, &["3"])
        ],
        assign_with(known, &[])
    );
}
