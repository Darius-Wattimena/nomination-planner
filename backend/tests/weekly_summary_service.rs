//! `WeeklySummaryServiceTest` of the Kotlin backend, on a clock fixed at Monday 2026-11-30 09:00 UTC

mod common;
mod fake_osu;
mod planner;

use std::sync::Arc;

use bnplanner::discord::{EmbedColor, NoDiscord};
use bnplanner::model::{Beatmap, BeatmapEvent, BeatmapEventType, BeatmapStatus, Gamemode, Time};
use bnplanner::service::text::relative_time;
use bnplanner::service::weekly_summary::{Times, WeeklySummaryService};
use common::planner::{beatmap, mode};
use planner::{Planner, Sent, nominator};

const NOW: &str = "2026-11-30T09:00:00Z";
const DAY: i64 = 24 * 60 * 60 * 1000;

fn now() -> Time {
    NOW.parse().unwrap()
}

fn days_ago(days: i64) -> Time {
    now().plus_millis(-days * DAY)
}

/// As Discord shows it, like "3 days ago"
fn ago(days: i64) -> String {
    relative_time(days_ago(days))
}

fn link(id: &str) -> String {
    format!("[Artist {id} - Title {id}](https://osu.ppy.sh/beatmapsets/{id})")
}

const NOTHING: &str = "**Gone quiet (no change for 21+ days)**
Nothing has gone quiet.

**Waiting for a second nominator**
Nobody is waiting for a second nominator.

**Last 7 days:** 0 qualified · 0 ranked";

async fn planner() -> Planner {
    let planner = Planner::new().await;
    planner.clock.set(NOW.parse().unwrap());
    planner
        .user(
            "20",
            "Rory",
            &[nominator(Gamemode::Osu), nominator(Gamemode::Taiko)],
        )
        .await;
    planner
}

fn service(planner: &Planner) -> WeeklySummaryService {
    WeeklySummaryService::from_services(&planner.services)
}

fn updated(id: &str, days: i64) -> Beatmap {
    Beatmap {
        date_updated: days_ago(days),
        ..beatmap(id)
    }
}

async fn summary_of(planner: &Planner, gamemode: Gamemode) -> String {
    service(planner)
        .summarize(now(), Times::Discord)
        .await
        .unwrap()
        .into_iter()
        .find(|(it, _)| *it == gamemode)
        .unwrap()
        .1
}

fn before_blank_line(text: &str) -> &str {
    text.split("\n\n").next().unwrap()
}

#[tokio::test]
async fn should_tell_what_went_quiet_oldest_first_leaving_out_what_is_qualified_or_done() {
    let planner = planner().await;
    planner.save(updated("1", 21)).await;
    planner.save(updated("2", 40)).await;
    planner.save(updated("3", 20)).await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Qualified,
            ..updated("4", 50)
        })
        .await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Graved,
            ..updated("5", 50)
        })
        .await;
    planner
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Mania, "0", "0")].into(),
            ..updated("6", 50)
        })
        .await;

    let osu = summary_of(&planner, Gamemode::Osu).await;

    assert_eq!(
        format!(
            "**Gone quiet (no change for 21+ days)**\n- {} · changed {}\n- {} · changed {}",
            link("2"),
            ago(40),
            link("1"),
            ago(21)
        ),
        before_blank_line(&osu)
    );
}

#[tokio::test]
async fn should_leave_out_what_nobody_changed_for_90_days_like_the_website() {
    let planner = planner().await;
    planner.save(updated("1", 89)).await;
    planner.save(updated("2", 90)).await;

    let osu = summary_of(&planner, Gamemode::Osu).await;

    assert_eq!(
        format!(
            "**Gone quiet (no change for 21+ days)**\n- {} · changed {}",
            link("1"),
            ago(89)
        ),
        before_blank_line(&osu)
    );
}

#[tokio::test]
async fn should_only_show_the_oldest_that_went_quiet() {
    let planner = planner().await;
    for id in 1..=12 {
        planner.save(updated(&id.to_string(), 30 + id)).await;
    }

    let osu = summary_of(&planner, Gamemode::Osu).await;
    let quiet: Vec<&str> = before_blank_line(&osu).lines().collect();

    assert_eq!(12, quiet.len());
    assert_eq!(format!("- {} · changed {}", link("12"), ago(42)), quiet[1]);
    assert_eq!("and 2 more", *quiet.last().unwrap());
}

#[tokio::test]
async fn should_tell_the_five_longest_waiting_for_a_second_nominator_in_a_mode_that_needs_two() {
    let planner = planner().await;
    for id in 1..=6 {
        planner
            .save(Beatmap {
                gamemodes: vec![mode(Gamemode::Osu, "20", "0")].into(),
                ..updated(&id.to_string(), id)
            })
            .await;
    }
    // Both known, or only one needed
    planner
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Osu, "20", "21")].into(),
            ..updated("7", 10)
        })
        .await;
    planner
        .save(Beatmap {
            gamemodes: vec![
                mode(Gamemode::Osu, "21", "0"),
                mode(Gamemode::Taiko, "20", "0"),
            ]
            .into(),
            main_gamemodes: Some(vec![Gamemode::Osu].into()),
            ..updated("8", 10)
        })
        .await;
    // The main mode is undecided, or the only one, and the nominator unknown
    planner
        .save(Beatmap {
            gamemodes: vec![
                mode(Gamemode::Osu, "0", "77"),
                mode(Gamemode::Taiko, "20", "21"),
            ]
            .into(),
            ..updated("9", 1)
        })
        .await;

    let osu = summary_of(&planner, Gamemode::Osu).await;

    assert_eq!(
        format!(
            "**Waiting for a second nominator**
- {} · Unknown since {}
- {} · Rory since {}
- {} · Rory since {}
- {} · Rory since {}
- {} · Rory since {}
and 3 more",
            link("8"),
            ago(10),
            link("6"),
            ago(6),
            link("5"),
            ago(5),
            link("4"),
            ago(4),
            link("3"),
            ago(3)
        ),
        osu.split("\n\n").nth(1).unwrap()
    );
    // Only one is needed there
    let taiko = summary_of(&planner, Gamemode::Taiko).await;
    assert_eq!(
        "Nobody is waiting for a second nominator.",
        taiko.split("\n\n").nth(1).unwrap().lines().nth(1).unwrap()
    );
}

#[tokio::test]
async fn should_count_what_qualified_and_ranked_last_week_in_a_mode() {
    let planner = planner().await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Qualified,
            ..beatmap("1")
        })
        .await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Ranked,
            ..beatmap("2")
        })
        .await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Ranked,
            gamemodes: vec![mode(Gamemode::Taiko, "0", "0")].into(),
            ..beatmap("3")
        })
        .await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Ranked,
            ..beatmap("4")
        })
        .await;
    let event = |id: &str, kind, days, status| BeatmapEvent {
        status: Some(status),
        ..BeatmapEvent::new(id, kind, days_ago(days))
    };
    for event in [
        event(
            "1",
            BeatmapEventType::StatusChanged,
            1,
            BeatmapStatus::Qualified,
        ),
        event(
            "2",
            BeatmapEventType::StatusChanged,
            6,
            BeatmapStatus::Qualified,
        ),
        event("2", BeatmapEventType::Synced, 2, BeatmapStatus::Ranked),
        event(
            "3",
            BeatmapEventType::StatusChanged,
            2,
            BeatmapStatus::Ranked,
        ),
        event(
            "4",
            BeatmapEventType::StatusChanged,
            8,
            BeatmapStatus::Ranked,
        ),
    ] {
        planner.services.events.insert(&event).await.unwrap();
    }

    let osu = summary_of(&planner, Gamemode::Osu).await;
    let taiko = summary_of(&planner, Gamemode::Taiko).await;

    assert_eq!(
        "**Last 7 days:** 2 qualified · 1 ranked",
        osu.lines().last().unwrap()
    );
    assert_eq!(
        "**Last 7 days:** 0 qualified · 1 ranked",
        taiko.lines().last().unwrap()
    );
}

#[tokio::test]
async fn should_preview_every_mode() {
    let planner = planner().await;
    planner
        .save(Beatmap {
            gamemodes: vec![mode(Gamemode::Mania, "20", "0")].into(),
            ..updated("1", 1)
        })
        .await;

    let preview = service(&planner).preview_at(now()).await.unwrap();

    assert_eq!(
        format!("# osu!\n{NOTHING}"),
        preview.split("\n\n# osu!taiko").next().unwrap()
    );
    assert_eq!(
        vec!["# osu!", "# osu!taiko", "# osu!catch", "# osu!mania"],
        preview
            .lines()
            .filter(|it| it.starts_with("# "))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        // The times written out, which the website shows as text
        format!("- {} · Rory since 1 day ago", link("1")),
        preview
            .split("# osu!mania")
            .nth(1)
            .unwrap()
            .lines()
            .nth(5)
            .unwrap()
    );
    // The clock's own time
    let current = service(&planner).preview().await.unwrap();
    assert_eq!(Gamemode::ALL.len(), current.split("# ").count() - 1);
    assert_eq!(preview, current);
}

#[tokio::test]
async fn should_post_every_mode_to_its_own_channels() {
    let planner = planner().await;

    service(&planner).post_at(now()).await.unwrap();

    let expected: Vec<Sent> = Gamemode::ALL
        .iter()
        .map(|gamemode| Sent {
            description: NOTHING.to_owned(),
            color: EmbedColor::Blue,
            confidential: false,
            gamemodes: vec![*gamemode],
            thumbnail: None,
            footer: Some("Nomination Planner".to_owned()),
            title: Some(format!("{} weekly summary", gamemode.osu_name())),
        })
        .collect();
    assert_eq!(expected, planner.discord.sent());
    service(&planner).post().await.unwrap();
    assert_eq!(8, planner.discord.sent().len());
}

#[tokio::test]
async fn should_post_nothing_without_discord() {
    let planner = planner().await;
    let without_discord = WeeklySummaryService::new(
        planner.services.beatmaps.clone(),
        planner.services.events.clone(),
        planner.services.user_service.clone(),
        Arc::new(NoDiscord),
        planner.clock.clone(),
    );

    without_discord.post_at(now()).await.unwrap();

    assert_eq!(Vec::<Sent>::new(), planner.discord.sent());
}
