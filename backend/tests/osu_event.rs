//! `OsuEventTest` of the Kotlin backend: how what happened on osu! changes the beatmaps on the planner. And what is kept of
//! it, of `BeatmapHistoryTest`.

mod common;
mod fake_osu;
mod planner;

use bnplanner::discord::{EmbedColor, Gamemode as DiscordGamemode};
use bnplanner::model::{
    Beatmap, BeatmapEvent, BeatmapEventType, BeatmapGamemode, BeatmapStatus, BeatmapsetEventType,
    Gamemode, Id, Time,
};
use bnplanner::osu::model::{BeatmapsetEvent, Comment, EventBeatmapset};
use common::planner::{beatmap, mode, mode_nominated, time, updated};
use planner::{Planner, Sent, id, nominator};

const TOKEN: &str = "own";

fn at() -> Time {
    time("2026-11-26T18:51:07Z")
}

pub fn event(
    kind: &str,
    beatmap: Option<u32>,
    user: Option<u32>,
    modes: Option<&[&str]>,
) -> BeatmapsetEvent {
    BeatmapsetEvent {
        id: 8058988,
        event_type: kind.to_owned(),
        comment: modes.map(|it| Comment {
            modes: Some(it.iter().map(|mode| (*mode).to_owned()).collect()),
            ..Comment::default()
        }),
        created_at: "2026-11-26T18:51:07Z".parse().unwrap(),
        user_id: user,
        beatmapset: beatmap.map(|id| EventBeatmapset { id }),
    }
}

fn of(kind: &str) -> BeatmapsetEvent {
    event(kind, Some(1), None, None)
}

fn by(kind: &str, user: u32) -> BeatmapsetEvent {
    event(kind, Some(1), Some(user), None)
}

fn nominate(user: u32, modes: &[&str]) -> BeatmapsetEvent {
    event("nominate", Some(1), Some(user), Some(modes))
}

fn with(gamemodes: Vec<BeatmapGamemode>, status: BeatmapStatus) -> Beatmap {
    Beatmap {
        gamemodes: gamemodes.into(),
        status,
        ..beatmap("1")
    }
}

/// A message about beatmap 1, by `author`
fn message(text: &str, color: EmbedColor, author: &str, gamemodes: &[DiscordGamemode]) -> Sent {
    Sent::new(
        text,
        color,
        gamemodes,
        "https://b.ppy.sh/thumb/1l.jpg",
        author,
        "",
    )
}

/// What osu! did itself
const OSU: &str = "osu!";
/// The last lines of a message about beatmap 1, with its only gamemode
const MAPPER_OSU: &str = "\n**[Artist 1 - Title 1](https://osu.ppy.sh/beatmapsets/1)**\nMapped by [Mapper](https://osu.ppy.sh/users/10) <:mode_osu:1>";

async fn planner() -> Planner {
    let planner = Planner::new().await;
    planner
        .user("20", "Nominator 20", &[nominator(Gamemode::Osu)])
        .await;
    planner
        .user(
            "21",
            "Nominator 21",
            &[nominator(Gamemode::Osu), nominator(Gamemode::Taiko)],
        )
        .await;
    planner
        .user("22", "Nominator 22", &[nominator(Gamemode::Osu)])
        .await;
    planner.user("10", "Mapper", &[]).await;
    planner
}

async fn apply(planner: &Planner, event: BeatmapsetEvent) -> Option<Beatmap> {
    planner
        .services
        .beatmap_sync
        .apply_osu_event(TOKEN, &event)
        .await
        .unwrap()
        .map(|it| (*it).clone())
}

#[tokio::test]
async fn should_mark_the_nomination_of_a_planned_nominator() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode(Gamemode::Osu, "20", "21")],
            BeatmapStatus::Pending,
        ))
        .await;

    let changed = apply(&planner, nominate(21, &["osu"])).await;

    let expected = Beatmap {
        date_updated: at(),
        ..with(
            vec![mode_nominated(Gamemode::Osu, "20", "21", false, true)],
            BeatmapStatus::Nominated,
        )
    };
    assert_eq!(Some(expected.clone()), changed);
    assert_eq!(expected, planner.stored("1"));
    assert_eq!(
        message(
            &format!("🟣 Status: Nominated <:mode_osu:1>{MAPPER_OSU}"),
            EmbedColor::Blue,
            "Nominator 21",
            &[DiscordGamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_take_the_place_of_a_missing_nominator_before_one_who_is_planned() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode(Gamemode::Osu, "20", "0")],
            BeatmapStatus::Pending,
        ))
        .await;

    apply(&planner, nominate(21, &["osu"])).await;

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "20", "21", false, true)],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_take_the_place_of_a_planned_nominator_who_did_not_nominate() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "22", false, true)],
            BeatmapStatus::Pending,
        ))
        .await;

    apply(&planner, nominate(21, &["osu"])).await;

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "21", "22", true, true)],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_replace_the_first_nominator_when_both_nominated_already_like_a_sync() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "22", true, true)],
            BeatmapStatus::Pending,
        ))
        .await;

    apply(&planner, nominate(21, &["osu"])).await;

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "21", "22", true, true)],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_add_a_gamemode_that_was_nominated_leaving_out_one_the_planner_does_not_know() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode(Gamemode::Osu, "20", "22")],
            BeatmapStatus::Pending,
        ))
        .await;

    apply(&planner, nominate(21, &["taiko", "quaver"])).await;

    assert_eq!(
        vec![
            mode(Gamemode::Osu, "20", "22"),
            mode_nominated(Gamemode::Taiko, "21", "0", true, false)
        ],
        planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(
        vec![DiscordGamemode::Osu, DiscordGamemode::Taiko],
        planner.discord.single().gamemodes
    );
}

#[tokio::test]
async fn should_ask_osu_about_a_nominator_the_planner_does_not_know_yet() {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    planner
        .osu
        .user(30, "New nominator", r#"[{"id":28,"playmodes":["osu"]}]"#);

    apply(&planner, nominate(30, &["osu"])).await;

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "30", "0", true, false)],
        planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(
        vec![nominator(Gamemode::Osu)],
        planner.find_user("30").unwrap().gamemodes.to_vec()
    );
    assert_eq!(
        Some(format!("Bearer {TOKEN}")),
        planner.osu.requests()[0].header("Authorization")
    );
}

#[tokio::test]
async fn should_change_nothing_and_fail_to_try_again_later_when_osu_gives_no_clear_answer_about_the_nominator()
 {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    planner
        .osu
        .respond("GET /api/v2/users/30?key=id", 500, "{}");

    let error = planner
        .services
        .beatmap_sync
        .apply_osu_event(TOKEN, &nominate(30, &["osu"]))
        .await
        .unwrap_err();

    assert_eq!(
        "Nominator 30 is unknown and osu! gave no clear answer (osuId: 1)",
        error.to_string()
    );
    assert_eq!(beatmap("1"), planner.stored("1"));
}

#[tokio::test]
async fn should_only_change_the_status_of_a_nomination_without_gamemodes_and_nothing_without_a_nominator()
 {
    let planner = planner().await;
    planner.save(beatmap("1")).await;

    assert_eq!(
        None,
        apply(&planner, event("nominate", Some(1), None, Some(&["osu"]))).await
    );
    assert_eq!(
        BeatmapStatus::Nominated,
        apply(&planner, by("nominate", 21)).await.unwrap().status
    );
    assert_eq!(
        vec![mode(Gamemode::Osu, "0", "0")],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_qualify() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "21", true, true)],
            BeatmapStatus::Nominated,
        ))
        .await;

    apply(&planner, of("qualify")).await;

    assert_eq!(BeatmapStatus::Qualified, planner.stored("1").status);
    assert_eq!(
        message(
            &format!("🔵 Status: Qualified{MAPPER_OSU}"),
            EmbedColor::Blue,
            OSU,
            &[DiscordGamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_rank_removing_the_gamemodes_without_nominations_like_a_sync() {
    let planner = planner().await;
    planner
        .save(with(
            vec![
                mode_nominated(Gamemode::Osu, "20", "21", true, true),
                mode(Gamemode::Taiko, "0", "0"),
            ],
            BeatmapStatus::Qualified,
        ))
        .await;

    apply(&planner, of("rank")).await;

    assert_eq!(
        Beatmap {
            date_updated: at(),
            date_ranked: Some(at()),
            ..with(
                vec![mode_nominated(Gamemode::Osu, "20", "21", true, true)],
                BeatmapStatus::Ranked
            )
        },
        planner.stored("1")
    );
    assert_eq!(
        message(
            &format!("🟢 Status: Ranked{MAPPER_OSU}"),
            EmbedColor::Green,
            OSU,
            &[DiscordGamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_keep_the_gamemodes_when_ranked_without_known_nominations() {
    let planner = planner().await;
    planner
        .save(with(
            vec![
                mode(Gamemode::Osu, "0", "0"),
                mode(Gamemode::Taiko, "0", "0"),
            ],
            BeatmapStatus::Qualified,
        ))
        .await;

    apply(&planner, of("rank")).await;

    assert_eq!(
        vec![
            mode(Gamemode::Osu, "0", "0"),
            mode(Gamemode::Taiko, "0", "0")
        ],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_reset_every_nomination() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "21", true, false)],
            BeatmapStatus::Nominated,
        ))
        .await;

    apply(&planner, by("nomination_reset", 3)).await;

    assert_eq!(
        Beatmap {
            date_updated: at(),
            ..with(vec![mode(Gamemode::Osu, "20", "21")], BeatmapStatus::Reset)
        },
        planner.stored("1")
    );
    assert_eq!(
        message(
            &format!("🟤 Status: Reset{MAPPER_OSU}"),
            EmbedColor::Orange,
            OSU,
            &[DiscordGamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_disqualify() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "21", true, true)],
            BeatmapStatus::Qualified,
        ))
        .await;

    apply(&planner, by("disqualify", 22)).await;

    assert_eq!(
        vec![mode(Gamemode::Osu, "20", "21")],
        planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(BeatmapStatus::Disqualified, planner.stored("1").status);
    assert_eq!(
        message(
            &format!("🔴 Status: Disqualified{MAPPER_OSU}"),
            EmbedColor::Orange,
            "Nominator 22",
            &[DiscordGamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_tell_who_disqualified_and_where_they_said_why() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "21", true, true)],
            BeatmapStatus::Qualified,
        ))
        .await;

    apply(
        &planner,
        BeatmapsetEvent {
            comment: Some(Comment {
                beatmap_discussion_id: Some(5887075),
                ..Comment::default()
            }),
            ..by("disqualify", 22)
        },
    )
    .await;

    assert_eq!(
        message(
            &format!(
                "🔴 Status: Disqualified\n💬 [Nominator 22](https://osu.ppy.sh/users/22): [see the discussion](https://osu.ppy.sh/beatmapsets/1/discussion/-/generalAll#/5887075){MAPPER_OSU}"
            ),
            EmbedColor::Orange,
            "Nominator 22",
            &[DiscordGamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_tell_who_reset_and_why_from_an_old_event() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "21", true, false)],
            BeatmapStatus::Nominated,
        ))
        .await;
    let old: BeatmapsetEvent = serde_json::from_value(serde_json::json!({
        "id": 1,
        "type": "nomination_reset",
        "comment": "kiai *is* off\nin the last chorus",
        "created_at": "2026-11-26T18:51:07Z",
        "user_id": 22,
        "beatmapset": { "id": 1 }
    }))
    .unwrap();

    apply(&planner, old).await;

    assert_eq!(
        message(
            &format!(
                "🟤 Status: Reset\n💬 [Nominator 22](https://osu.ppy.sh/users/22): kiai \\*is\\* off in the last chorus{MAPPER_OSU}"
            ),
            EmbedColor::Orange,
            "Nominator 22",
            &[DiscordGamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_take_back_the_nomination_of_whoever_osu_tells_without_a_message() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "21", true, true)],
            BeatmapStatus::Qualified,
        ))
        .await;

    apply(&planner, by("nomination_reset_received", 20)).await;

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "20", "21", false, true)],
        planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(BeatmapStatus::Qualified, planner.stored("1").status);
    assert!(planner.discord.sent().is_empty());
}

#[tokio::test]
async fn should_leave_a_ranked_beatmap_alone_like_a_sync() {
    let planner = planner().await;
    let ranked = planner
        .save(Beatmap {
            status: BeatmapStatus::Ranked,
            ..beatmap("1")
        })
        .await;

    assert_eq!(None, apply(&planner, by("disqualify", 22)).await);
    assert_eq!(ranked, planner.stored("1"));
}

#[tokio::test]
async fn should_change_nothing_when_osu_tells_what_is_known_already() {
    let planner = planner().await;
    let qualified = planner
        .save(Beatmap {
            status: BeatmapStatus::Qualified,
            ..beatmap("1")
        })
        .await;
    let version = planner.services.beatmaps.changes().version();

    assert_eq!(None, apply(&planner, of("qualify")).await);
    assert_eq!(qualified, planner.stored("1"));
    assert_eq!(updated(), planner.stored("1").date_updated);
    assert!(planner.discord.sent().is_empty());
    assert_eq!(version, planner.services.beatmaps.changes().version());
    assert!(
        planner
            .services
            .events
            .find_newest(&id("1"), 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn should_ignore_beatmaps_that_are_not_on_the_planner_deleted_beatmap_sets_and_other_events()
{
    let planner = planner().await;
    planner.save(beatmap("1")).await;

    assert_eq!(
        None,
        apply(
            &planner,
            event("nominate", Some(2), Some(30), Some(&["osu"]))
        )
        .await
    );
    assert_eq!(
        None,
        apply(&planner, event("nominate", None, Some(30), Some(&["osu"]))).await
    );
    assert_eq!(None, apply(&planner, of("love")).await);
    assert_eq!(beatmap("1"), planner.stored("1"));
    assert!(planner.osu.calls().is_empty());
}

#[tokio::test]
async fn should_work_without_discord() {
    let planner = Planner::new().await;
    planner.save(beatmap("1")).await;

    assert_eq!(
        BeatmapStatus::Qualified,
        apply(&planner, of("qualify")).await.unwrap().status
    );
}

// BeatmapHistoryTest

#[tokio::test]
async fn should_keep_what_happened_on_osu_with_who_did_it_where_known() {
    let planner = planner().await;
    planner
        .save(with(
            vec![mode_nominated(Gamemode::Osu, "20", "21", true, true)],
            BeatmapStatus::Pending,
        ))
        .await;

    apply(&planner, of("qualify")).await;
    apply(&planner, by("disqualify", 22)).await;
    apply(&planner, by("nomination_reset_received", 20)).await;
    apply(&planner, nominate(20, &["osu"])).await;

    let changed = |user: Option<&str>, gamemodes: Vec<Gamemode>, status, kind| BeatmapEvent {
        user_id: user.map(Id::from),
        gamemodes,
        status: Some(status),
        osu_event: Some(kind),
        ..BeatmapEvent::new("1", BeatmapEventType::StatusChanged, at())
    };
    let mut history = planner
        .services
        .events
        .find_newest(&id("1"), 100)
        .await
        .unwrap();
    history.reverse();
    assert_eq!(
        vec![
            changed(
                None,
                vec![],
                BeatmapStatus::Qualified,
                BeatmapsetEventType::Qualify
            ),
            changed(
                Some("22"),
                vec![],
                BeatmapStatus::Disqualified,
                BeatmapsetEventType::Disqualify
            ),
            changed(
                Some("20"),
                vec![Gamemode::Osu],
                BeatmapStatus::Nominated,
                BeatmapsetEventType::Nominate
            ),
        ],
        history
    );
}
