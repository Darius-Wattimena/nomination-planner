//! The changing parts of `BeatmapServiceTest` and `BeatmapHistoryTest` of the Kotlin backend: adding, deleting, the note, the
//! status and the nominators of a beatmap, what they keep in its history and the Discord messages they send. The sync parts
//! are in `beatmap_sync.rs`, the reading parts in `beatmap_filter.rs`.
//!
//! Not here: "Should not report a beatmap that is already deleted by someone else" mocks the datasource to delete it between
//! finding and deleting, which the store's lock makes impossible to set up from outside.

mod common;
mod fake_osu;
mod planner;

use std::sync::Arc;
use std::time::Duration;

use bnplanner::discord::{EmbedColor, NoDiscord};
use bnplanner::model::{
    Beatmap, BeatmapEvent, BeatmapEventType, BeatmapGamemode, BeatmapStatus, Gamemode, Id,
    NewBeatmap, User,
};
use bnplanner::osu::OsuError;
use bnplanner::service::beatmap_changes::{
    AddResult, BeatmapChanges, NominatorChange, changed_nominator_line,
};
use bnplanner::service::text::relative_time;
use bnplanner::service::{ServiceError, discord_gamemodes};
use common::planner::{added, beatmap, mode, mode_nominated, updated};
use planner::{OsuBeatmap, Planner, Sent, icons, id, nominator};

const TOKEN: &str = "made-up-token";

/// Who is logged in, `LOGIN` of the Kotlin tests
fn login() -> Id {
    id("99")
}

/// The last lines of a message about beatmap 1, with the icons of its gamemodes
fn beatmap_1(icons: &str) -> String {
    format!(
        "\n**[Artist 1 - Title 1](https://osu.ppy.sh/beatmapsets/1)**\nMapped by [Mapper](https://osu.ppy.sh/users/10) {icons}"
    )
}

/// The same for beatmap 1 with only osu!
const MAPPER_OSU: &str = "\n**[Artist 1 - Title 1](https://osu.ppy.sh/beatmapsets/1)**\nMapped by [Mapper](https://osu.ppy.sh/users/10) <:mode_osu:1>";
const OSU: &str = "<:mode_osu:1>";
const CATCH: &str = "<:mode_catch:3>";
const MANIA: &str = "<:mode_mania:4>";

/// The planner with the editor (99) and the mapper (10) known
async fn planner() -> Planner {
    let planner = Planner::new().await;
    planner.user("99", "Editor", &[]).await;
    planner.user("10", "Mapper", &[]).await;
    planner
}

fn changes(planner: &Planner) -> &BeatmapChanges {
    &planner.services.beatmap_changes
}

async fn users(planner: &Planner, ids: &[&str]) {
    for id in ids {
        planner.user(id, &format!("User {id}"), &[]).await;
    }
}

fn with(id: &str, gamemodes: Vec<BeatmapGamemode>) -> Beatmap {
    Beatmap {
        gamemodes: gamemodes.into(),
        ..beatmap(id)
    }
}

/// An open gamemode
fn open(gamemode: Gamemode) -> BeatmapGamemode {
    mode(gamemode, "0", "0")
}

/// A message about a change of beatmap 1 by the editor
fn update(
    description: &str,
    color: EmbedColor,
    confidential: bool,
    gamemodes: &[Gamemode],
) -> Sent {
    Sent {
        description: description.to_owned(),
        color,
        confidential,
        gamemodes: discord_gamemodes(gamemodes.iter().copied()),
        thumbnail: Some("https://b.ppy.sh/thumb/1l.jpg".to_owned()),
        footer: Some("Editor".to_owned()),
        title: None,
    }
}

fn link(id: &str) -> String {
    format!("[User {id}](https://osu.ppy.sh/users/{id})")
}

fn new_beatmap(id: &str, gamemodes: &[Gamemode]) -> NewBeatmap {
    NewBeatmap {
        osu_id: Id::from(id),
        gamemodes: gamemodes.to_vec(),
    }
}

async fn add(planner: &Planner, id: &str, gamemodes: &[Gamemode]) -> AddResult {
    changes(planner)
        .add_beatmap(TOKEN, &login(), &new_beatmap(id, gamemodes))
        .await
        .unwrap()
}

async fn added_beatmap(planner: &Planner, id: &str, gamemodes: &[Gamemode]) -> Arc<Beatmap> {
    match add(planner, id, gamemodes).await {
        AddResult::Added(beatmap) => beatmap,
        other => panic!("Expected beatmap {id} to be added, but got {other:?}"),
    }
}

/// Oldest first, which is easier to read in a test
async fn history(planner: &Planner, id: &str) -> Vec<BeatmapEvent> {
    let mut events = planner
        .services
        .events
        .find_newest(&Id::from(id), 100)
        .await
        .unwrap();
    events.reverse();
    events
}

fn types(events: &[BeatmapEvent]) -> Vec<BeatmapEventType> {
    events.iter().map(|it| it.kind).collect()
}

/// An event of beatmap 1 by the editor
fn by_editor(kind: BeatmapEventType, at: bnplanner::model::Time) -> BeatmapEvent {
    BeatmapEvent {
        user_id: Some(login()),
        ..BeatmapEvent::new("1", kind, at)
    }
}

// Delete

#[tokio::test]
async fn should_delete_a_beatmap() {
    let planner = planner().await;
    planner
        .save(with("1", vec![open(Gamemode::Osu), open(Gamemode::Mania)]))
        .await;
    planner.save(beatmap("2")).await;

    assert!(
        changes(&planner)
            .delete_beatmap(&login(), &id("1"))
            .await
            .unwrap()
    );
    assert_eq!(vec![beatmap("2")], planner.beatmaps());
    assert_eq!(
        update(
            &format!(
                "🗑️ Deleted from the planner · added {}{}",
                relative_time(added()),
                beatmap_1(&format!("{OSU} {MANIA}"))
            ),
            EmbedColor::Red,
            true,
            &[Gamemode::Osu, Gamemode::Mania]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_not_report_deleting_an_unknown_beatmap() {
    let planner = planner().await;

    assert!(
        !changes(&planner)
            .delete_beatmap(&login(), &id("1"))
            .await
            .unwrap()
    );
    assert_eq!(Vec::<Sent>::new(), planner.discord.sent());
}

// Add

#[tokio::test]
async fn should_add_a_beatmap() {
    let planner = planner().await;
    OsuBeatmap::new(1).respond(&planner.osu);

    let result = added_beatmap(&planner, "1", &[Gamemode::Fruits, Gamemode::Osu]).await;

    let stored = planner.stored("1");
    assert_eq!(planner.now(), stored.date_added);
    assert_eq!(
        Beatmap {
            date_added: stored.date_added,
            date_updated: stored.date_added,
            ..with("1", vec![open(Gamemode::Fruits), open(Gamemode::Osu)])
        },
        stored
    );
    assert_eq!(stored, *result);
    assert_eq!(vec!["GET /api/v2/beatmapsets/1"], planner.osu.calls());
    assert_eq!(
        Some(format!("Bearer {TOKEN}")),
        planner.osu.requests()[0].header("authorization")
    );
    assert_eq!(
        update(
            &format!(
                "🌟 Added to the planner{}",
                beatmap_1(&format!("{CATCH} {OSU}"))
            ),
            EmbedColor::Green,
            true,
            &[Gamemode::Fruits, Gamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_not_add_a_beatmap_that_is_already_on_the_planner() {
    let planner = planner().await;
    planner
        .save(Beatmap {
            note: "known".into(),
            ..beatmap("1")
        })
        .await;

    assert_eq!(
        AddResult::AlreadyOnPlanner,
        add(&planner, "1", &[Gamemode::Mania]).await
    );
    assert_eq!(
        vec![open(Gamemode::Osu)],
        planner.stored("1").gamemodes.to_vec()
    );
    assert!(planner.osu.calls().is_empty());
}

#[tokio::test]
async fn should_not_add_a_beatmap_someone_else_added_in_the_meantime() {
    let planner = planner().await;
    let osu = OsuBeatmap::new(1);
    osu.respond(&planner.osu);
    planner.osu.respond_slowly(
        "GET /api/v2/beatmapsets/1",
        Duration::from_millis(300),
        osu.body(),
    );

    let adding = add(&planner, "1", &[Gamemode::Mania]);
    let first = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        planner
            .save(Beatmap {
                note: "first".into(),
                ..beatmap("1")
            })
            .await;
    };
    let (result, ()) = tokio::join!(adding, first);

    assert_eq!(AddResult::AlreadyOnPlanner, result);
    assert_eq!("first", &*planner.stored("1").note);
    assert_eq!(Vec::<Sent>::new(), planner.discord.sent());
    assert!(history(&planner, "1").await.is_empty());
}

#[tokio::test]
async fn should_not_add_a_beatmap_unknown_to_osu() {
    let planner = planner().await;

    assert_eq!(
        AddResult::UnknownToOsu,
        add(&planner, "1", &[Gamemode::Osu]).await
    );
    assert!(planner.beatmaps().is_empty());
}

#[tokio::test]
async fn should_find_an_unknown_mapper_when_adding_a_beatmap() {
    let planner = planner().await;
    OsuBeatmap {
        user_id: 11,
        creator: "New".into(),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    planner.osu.user(11, "New", "[]");

    added_beatmap(&planner, "1", &[Gamemode::Osu]).await;

    assert_eq!(
        vec!["GET /api/v2/beatmapsets/1", "GET /api/v2/users/11?key=id"],
        planner.osu.calls()
    );
    assert_eq!("New", &*planner.find_user("11").unwrap().username);
    assert_eq!(2, planner.discord.sent().len());
}

#[tokio::test]
async fn should_search_a_restricted_mapper_again_when_adding_a_beatmap() {
    let planner = planner().await;
    planner
        .services
        .users
        .save_user(User {
            restricted: Some(true),
            ..User::new("11", "RESTRICTED", Vec::new())
        })
        .await
        .unwrap();
    planner
        .services
        .users
        .save_user(User {
            restricted: Some(false),
            ..User::new("12", "Fine", Vec::new())
        })
        .await
        .unwrap();
    OsuBeatmap {
        user_id: 11,
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    OsuBeatmap {
        user_id: 12,
        ..OsuBeatmap::new(2)
    }
    .respond(&planner.osu);
    planner.osu.user(11, "Unrestricted", "[]");

    added_beatmap(&planner, "1", &[Gamemode::Osu]).await;
    added_beatmap(&planner, "2", &[Gamemode::Osu]).await;

    assert_eq!("Unrestricted", &*planner.find_user("11").unwrap().username);
    assert_eq!("Fine", &*planner.find_user("12").unwrap().username);
    assert_eq!(
        1,
        planner
            .osu
            .calls()
            .iter()
            .filter(|it| it.starts_with("GET /api/v2/users"))
            .count()
    );
}

#[tokio::test]
async fn should_add_a_beatmap_with_the_mapper_name_of_osu_when_the_mapper_cant_be_found() {
    let planner = planner().await;
    OsuBeatmap {
        user_id: 11,
        creator: "New".into(),
        ..OsuBeatmap::new(1)
    }
    .respond(&planner.osu);
    planner
        .osu
        .respond("GET /api/v2/users/11?key=id", 503, "{}");

    let beatmap = added_beatmap(&planner, "1", &[Gamemode::Osu]).await;

    assert_eq!("New", &*beatmap.mapper);
    assert_eq!(id("11"), beatmap.mapper_id);
    assert_eq!(vec![id("1")], ids_of(&planner.beatmaps()));
    assert_eq!(None, planner.find_user("11"));
}

#[tokio::test]
async fn should_tell_when_osu_fails_to_answer_about_a_beatmap_to_add() {
    let planner = planner().await;
    planner.osu.respond("GET /api/v2/beatmapsets/2", 401, "{}");
    planner.osu.respond("GET /api/v2/beatmapsets/3", 503, "{}");
    let changes = changes(&planner);

    assert!(matches!(
        changes
            .add_beatmap(TOKEN, &login(), &new_beatmap("3", &[Gamemode::Osu]))
            .await,
        Err(ServiceError::Osu(OsuError::Unavailable { .. }))
    ));
    assert!(matches!(
        changes
            .add_beatmap(TOKEN, &login(), &new_beatmap("2", &[Gamemode::Osu]))
            .await,
        Err(ServiceError::Osu(OsuError::LoginExpired))
    ));
    assert!(planner.beatmaps().is_empty());
}

#[tokio::test]
async fn should_add_a_gamemode_given_twice_once() {
    let planner = planner().await;
    OsuBeatmap::new(1).respond(&planner.osu);

    let beatmap = added_beatmap(&planner, "1", &[Gamemode::Osu, Gamemode::Osu]).await;

    assert_eq!(vec![open(Gamemode::Osu)], beatmap.gamemodes.to_vec());
}

fn ids_of(beatmaps: &[Beatmap]) -> Vec<Id> {
    beatmaps.iter().map(|it| it.osu_id.clone()).collect()
}

// Note

#[tokio::test]
async fn should_update_the_note() {
    let planner = planner().await;
    planner
        .save(Beatmap {
            note: "old".into(),
            ..beatmap("1")
        })
        .await;

    assert!(
        changes(&planner)
            .update_beatmap_note(&login(), &id("1"), "first\n    second\n third")
            .await
            .unwrap()
    );
    assert_eq!("first\n    second\n third", &*planner.stored("1").note);
    assert_eq!(planner.now(), planner.stored("1").date_updated);
    assert_eq!(
        // On one line
        update(
            &format!("📝 Note: first second third{MAPPER_OSU}"),
            EmbedColor::Orange,
            true,
            &[Gamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_shorten_the_note_and_keep_its_markdown_as_text() {
    let planner = planner().await;
    planner.save(beatmap("1")).await;

    changes(&planner)
        .update_beatmap_note(
            &login(),
            &id("1"),
            &format!("a ```b``` **c** {}", "long ".repeat(40)),
        )
        .await
        .unwrap();
    // 150 characters in all, before escaping
    let shortened = format!("{}lon…", "long ".repeat(26));
    assert_eq!(
        update(
            &format!("📝 Note: a \\`\\`\\`b\\`\\`\\` \\*\\*c\\*\\* {shortened}{MAPPER_OSU}"),
            EmbedColor::Orange,
            true,
            &[Gamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_clear_the_note() {
    let planner = planner().await;
    planner
        .save(Beatmap {
            note: "old".into(),
            ..beatmap("1")
        })
        .await;

    assert!(
        changes(&planner)
            .update_beatmap_note(&login(), &id("1"), "")
            .await
            .unwrap()
    );
    assert_eq!("", &*planner.stored("1").note);
    assert_eq!(
        update(
            &format!("📝 Note removed{MAPPER_OSU}"),
            EmbedColor::Orange,
            true,
            &[Gamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_not_update_an_unchanged_note_or_an_unknown_beatmap() {
    let planner = planner().await;
    let same = Beatmap {
        note: "same".into(),
        ..beatmap("1")
    };
    planner.save(same.clone()).await;
    let version = planner.services.beatmaps.changes().version();

    assert!(
        changes(&planner)
            .update_beatmap_note(&login(), &id("1"), "same")
            .await
            .unwrap()
    );
    assert!(
        !changes(&planner)
            .update_beatmap_note(&login(), &id("2"), "new")
            .await
            .unwrap()
    );
    assert_eq!(same, planner.stored("1"));
    assert_eq!(version, planner.services.beatmaps.changes().version());
    assert_eq!(Vec::<Sent>::new(), planner.discord.sent());
}

// Status

#[tokio::test]
async fn should_update_the_status() {
    for (status, icon, name) in [
        (BeatmapStatus::Qualified, "🔵", "Qualified"),
        (BeatmapStatus::Nominated, "🟣", "Nominated"),
        (BeatmapStatus::Disqualified, "🔴", "Disqualified"),
        (BeatmapStatus::Reset, "🟤", "Reset"),
        (BeatmapStatus::Ranked, "🟢", "Ranked"),
        (BeatmapStatus::Graved, "⚫", "Graveyard"),
        (BeatmapStatus::Unfinished, "🟠", "Unfinished"),
    ] {
        let planner = planner().await;
        planner.save(beatmap("1")).await;

        assert!(
            changes(&planner)
                .update_beatmap_status(&login(), &id("1"), status)
                .await
                .unwrap()
        );
        let stored = planner.stored("1");
        assert_eq!(status, stored.status);
        if status == BeatmapStatus::Ranked {
            assert_eq!(Some(planner.now()), stored.date_ranked);
        } else {
            assert_eq!(None, stored.date_ranked);
        }
        assert_eq!(planner.now(), stored.date_updated);
        assert_eq!(
            update(
                &format!("{icon} Status: {name}{MAPPER_OSU}"),
                EmbedColor::Orange,
                true,
                &[Gamemode::Osu]
            ),
            planner.discord.single(),
            "{status}"
        );
    }
}

#[tokio::test]
async fn should_update_the_status_to_pending() {
    let planner = planner().await;
    planner
        .save(Beatmap {
            status: BeatmapStatus::Ranked,
            date_ranked: Some(updated()),
            ..beatmap("1")
        })
        .await;

    assert!(
        changes(&planner)
            .update_beatmap_status(&login(), &id("1"), BeatmapStatus::Pending)
            .await
            .unwrap()
    );
    // No longer ranked
    assert_eq!(None, planner.stored("1").date_ranked);
    assert_eq!(
        update(
            &format!("🟡 Status: Pending{MAPPER_OSU}"),
            EmbedColor::Orange,
            true,
            &[Gamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_not_update_an_unchanged_status_or_an_unknown_beatmap() {
    let planner = planner().await;
    planner.save(beatmap("1")).await;
    let changes = changes(&planner);

    assert!(
        changes
            .update_beatmap_status(&login(), &id("1"), BeatmapStatus::Pending)
            .await
            .unwrap()
    );
    assert!(
        !changes
            .update_beatmap_status(&login(), &id("2"), BeatmapStatus::Pending)
            .await
            .unwrap()
    );
    assert_eq!(beatmap("1"), planner.stored("1"));

    let ranked = Beatmap {
        status: BeatmapStatus::Ranked,
        date_ranked: Some(updated()),
        ..beatmap("3")
    };
    planner.save(ranked.clone()).await;
    assert!(
        changes
            .update_beatmap_status(&login(), &id("3"), BeatmapStatus::Ranked)
            .await
            .unwrap()
    );
    assert_eq!(ranked, planner.stored("3"));
    assert_eq!(Vec::<Sent>::new(), planner.discord.sent());
}

// Nominators

#[test]
fn should_say_how_a_nominator_changed_with_its_colour() {
    let five = User::new("5", "User 5", Vec::new());
    let six = User::new("6", "User 6", Vec::new());
    let none = User::new("0", "None", Vec::new());
    let icons = icons();
    let line = |new: Option<&User>, old: Option<&User>| {
        changed_nominator_line(new, old, Gamemode::Fruits, &icons)
    };

    assert_eq!(
        Some((format!("✅ Added {} {CATCH}", link("5")), EmbedColor::Green)),
        line(Some(&five), Some(&none))
    );
    assert_eq!(
        Some((format!("❌ Removed {} {CATCH}", link("6")), EmbedColor::Red)),
        line(None, Some(&six))
    );
    assert_eq!(
        Some((
            format!("🔄 Replaced {} with {} {CATCH}", link("6"), link("5")),
            EmbedColor::Orange
        )),
        line(Some(&five), Some(&six))
    );
    assert_eq!(None, line(None, Some(&none)));
    assert_eq!(None, line(Some(&five), Some(&five)));
    // Without the emoji, osu!'s name of the gamemode
    assert_eq!(
        Some((
            format!("✅ Added {} (osu!catch)", link("5")),
            EmbedColor::Green
        )),
        changed_nominator_line(
            Some(&five),
            None,
            Gamemode::Fruits,
            &bnplanner::discord::ModeIcons::text()
        )
    );
}

async fn update_nominator(
    planner: &Planner,
    old: &str,
    new: &str,
    gamemode: Gamemode,
) -> NominatorChange {
    changes(planner)
        .update_beatmap_nominator(&login(), &id("1"), gamemode, &id(old), &id(new))
        .await
        .unwrap()
}

fn nominator_ids(beatmap: &Beatmap, at: usize) -> Vec<String> {
    beatmap.gamemodes[at]
        .nominators
        .iter()
        .map(|it| it.nominator_id.to_string())
        .collect()
}

#[tokio::test]
async fn should_update_the_first_nominator() {
    let planner = planner().await;
    users(&planner, &["5", "6", "7"]).await;
    planner
        .save(with(
            "1",
            vec![mode_nominated(Gamemode::Osu, "5", "6", true, true)],
        ))
        .await;

    let result = update_nominator(&planner, "5", "7", Gamemode::Osu).await;

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "7", "6", false, true)],
        planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(planner.now(), planner.stored("1").date_updated);
    let NominatorChange::Changed(beatmap) = result else {
        panic!("Expected a change but got {result:?}");
    };
    assert_eq!(vec!["7", "6"], nominator_ids(&beatmap, 0));
    assert_eq!(
        update(
            &format!(
                "🔄 Replaced {} with {} {OSU}{MAPPER_OSU}",
                link("5"),
                link("7")
            ),
            EmbedColor::Orange,
            false,
            &[Gamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_update_the_second_nominator() {
    let planner = planner().await;
    users(&planner, &["5", "6"]).await;
    planner
        .save(with(
            "1",
            vec![mode_nominated(Gamemode::Osu, "5", "6", true, true)],
        ))
        .await;

    update_nominator(&planner, "6", "0", Gamemode::Osu).await;

    assert_eq!(
        vec![mode_nominated(Gamemode::Osu, "5", "0", true, false)],
        planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(
        update(
            &format!("❌ Removed {} {OSU}{MAPPER_OSU}", link("6")),
            EmbedColor::Red,
            false,
            &[Gamemode::Osu]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_not_change_anything_when_the_old_nominator_is_already_replaced() {
    let planner = planner().await;
    users(&planner, &["5", "6", "7", "8"]).await;
    let beatmap = planner
        .save(with(
            "1",
            vec![mode_nominated(Gamemode::Osu, "5", "6", false, true)],
        ))
        .await;

    assert_eq!(
        NominatorChange::Conflict,
        update_nominator(&planner, "8", "7", Gamemode::Osu).await
    );
    assert_eq!(
        NominatorChange::Conflict,
        update_nominator(&planner, "8", "7", Gamemode::Mania).await
    );
    assert_eq!(beatmap, planner.stored("1"));
    assert_eq!(Vec::<Sent>::new(), planner.discord.sent());
}

#[tokio::test]
async fn should_not_set_the_same_nominator_twice() {
    let planner = planner().await;
    users(&planner, &["5"]).await;
    planner
        .save(with("1", vec![mode(Gamemode::Osu, "5", "0")]))
        .await;

    assert_eq!(
        NominatorChange::Conflict,
        update_nominator(&planner, "0", "5", Gamemode::Osu).await
    );
    assert_eq!(
        vec![mode(Gamemode::Osu, "5", "0")],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_add_a_gamemode_when_setting_its_nominator() {
    let planner = planner().await;
    users(&planner, &["5"]).await;
    planner.save(beatmap("1")).await;

    update_nominator(&planner, "0", "5", Gamemode::Fruits).await;

    assert_eq!(
        vec![open(Gamemode::Osu), mode(Gamemode::Fruits, "5", "0")],
        planner.stored("1").gamemodes.to_vec()
    );
    assert_eq!(
        update(
            &format!(
                "✅ Added {} {CATCH}{}",
                link("5"),
                beatmap_1(&format!("{OSU} {CATCH}"))
            ),
            EmbedColor::Green,
            false,
            &[Gamemode::Osu, Gamemode::Fruits]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_remove_a_gamemode_without_nominators_when_there_are_others() {
    let planner = planner().await;
    users(&planner, &["5", "6"]).await;
    planner
        .save(with(
            "1",
            vec![
                mode(Gamemode::Osu, "5", "0"),
                mode(Gamemode::Fruits, "0", "6"),
            ],
        ))
        .await;

    let result = update_nominator(&planner, "5", "0", Gamemode::Osu).await;

    assert_eq!(
        vec![mode(Gamemode::Fruits, "0", "6")],
        planner.stored("1").gamemodes.to_vec()
    );
    let NominatorChange::Changed(beatmap) = result else {
        panic!("Expected a change but got {result:?}");
    };
    assert_eq!(
        vec![Gamemode::Fruits],
        beatmap
            .gamemodes
            .iter()
            .map(|it| it.gamemode)
            .collect::<Vec<_>>()
    );
    // Also reported to the removed gamemode
    assert_eq!(
        update(
            &format!("❌ Removed {} {OSU}{}", link("5"), beatmap_1(CATCH)),
            EmbedColor::Red,
            false,
            &[Gamemode::Osu, Gamemode::Fruits]
        ),
        planner.discord.single()
    );
}

#[tokio::test]
async fn should_keep_the_last_gamemode_when_it_has_no_nominators() {
    let planner = planner().await;
    users(&planner, &["5"]).await;
    planner
        .save(with("1", vec![mode(Gamemode::Osu, "5", "0")]))
        .await;

    update_nominator(&planner, "5", "0", Gamemode::Osu).await;

    assert_eq!(
        vec![open(Gamemode::Osu)],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_keep_a_gamemode_having_only_a_second_nominator() {
    let planner = planner().await;
    users(&planner, &["5", "6"]).await;
    planner
        .save(with(
            "1",
            vec![mode(Gamemode::Osu, "5", "6"), open(Gamemode::Mania)],
        ))
        .await;

    update_nominator(&planner, "5", "0", Gamemode::Osu).await;

    assert_eq!(
        vec![open(Gamemode::Mania), mode(Gamemode::Osu, "0", "6")],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_move_the_updated_gamemode_to_the_end() {
    let planner = planner().await;
    users(&planner, &["5"]).await;
    planner
        .save(with("1", vec![open(Gamemode::Osu), open(Gamemode::Mania)]))
        .await;

    update_nominator(&planner, "0", "5", Gamemode::Osu).await;

    assert_eq!(
        vec![open(Gamemode::Mania), mode(Gamemode::Osu, "5", "0")],
        planner.stored("1").gamemodes.to_vec()
    );
}

#[tokio::test]
async fn should_not_update_a_nominator_of_an_unknown_beatmap() {
    let planner = planner().await;

    assert_eq!(
        NominatorChange::NotOnPlanner,
        update_nominator(&planner, "0", "5", Gamemode::Osu).await
    );
}

/// Quirk 3 of `docs/rust-rewrite.md`: the Kotlin backend still moved the time of the last change, woke every planner and sent
/// a message
#[tokio::test]
async fn should_change_nothing_when_an_open_spot_stays_open() {
    let planner = planner().await;
    let beatmap = planner
        .save(with("1", vec![mode(Gamemode::Osu, "5", "0")]))
        .await;
    let version = planner.services.beatmaps.changes().version();

    let result = update_nominator(&planner, "0", "0", Gamemode::Osu).await;

    assert_eq!(
        NominatorChange::Unchanged(Arc::new(beatmap.clone())),
        result
    );
    assert_eq!(beatmap, planner.stored("1"));
    assert_eq!(version, planner.services.beatmaps.changes().version());
    assert_eq!(Vec::<Sent>::new(), planner.discord.sent());
    assert!(history(&planner, "1").await.is_empty());
}

#[tokio::test]
async fn should_report_an_editor_the_planner_does_not_know_without_a_footer() {
    let planner = planner().await;
    planner
        .save(with("1", vec![mode(Gamemode::Osu, "5", "0")]))
        .await;
    let unknown = id("98");
    let changes = changes(&planner);

    changes
        .update_beatmap_nominator(&unknown, &id("1"), Gamemode::Osu, &id("5"), &id("0"))
        .await
        .unwrap();
    changes
        .update_beatmap_status(&unknown, &id("1"), BeatmapStatus::Reset)
        .await
        .unwrap();
    changes
        .update_beatmap_note(&unknown, &id("1"), "note")
        .await
        .unwrap();
    changes.delete_beatmap(&unknown, &id("1")).await.unwrap();
    OsuBeatmap::new(2).respond(&planner.osu);
    changes
        .add_beatmap(TOKEN, &unknown, &new_beatmap("2", &[Gamemode::Osu]))
        .await
        .unwrap();

    let sent = planner.discord.sent();
    assert_eq!(5, sent.len());
    assert!(sent.iter().all(|it| it.footer.is_none()), "{sent:?}");
}

#[tokio::test]
async fn should_work_without_discord() {
    let planner = planner().await;
    let services = &planner.services;
    let changes = BeatmapChanges::new(
        services.beatmaps.clone(),
        services.events.clone(),
        services.user_service.clone(),
        services.beatmap_sync.clone(),
        services.osu_client.clone(),
        Arc::new(NoDiscord),
        services.clock.clone(),
    );
    OsuBeatmap::new(1).respond(&planner.osu);

    changes
        .add_beatmap(TOKEN, &login(), &new_beatmap("1", &[Gamemode::Osu]))
        .await
        .unwrap();
    changes
        .update_beatmap_note(&login(), &id("1"), "note")
        .await
        .unwrap();
    changes
        .update_beatmap_status(&login(), &id("1"), BeatmapStatus::Reset)
        .await
        .unwrap();
    changes
        .update_beatmap_nominator(&login(), &id("1"), Gamemode::Osu, &id("0"), &id("10"))
        .await
        .unwrap();
    let stored = planner.stored("1");
    assert_eq!("note", &*stored.note);
    assert_eq!(BeatmapStatus::Reset, stored.status);
    assert_eq!(
        vec![mode(Gamemode::Osu, "10", "0")],
        stored.gamemodes.to_vec()
    );
    changes.delete_beatmap(&login(), &id("1")).await.unwrap();
    assert!(planner.beatmaps().is_empty());
    assert_eq!(Vec::<Sent>::new(), planner.discord.sent());
}

// BeatmapHistoryTest

/// The planner of `BeatmapHistoryTest`: Rory (20) and Other (21) can nominate
async fn history_planner() -> Planner {
    let planner = planner().await;
    planner
        .user(
            "20",
            "Rory",
            &[nominator(Gamemode::Osu), nominator(Gamemode::Taiko)],
        )
        .await;
    planner
        .user("21", "Other", &[nominator(Gamemode::Osu)])
        .await;
    planner
}

#[tokio::test]
async fn should_keep_who_added_a_beatmap() {
    let planner = history_planner().await;
    OsuBeatmap::new(1).respond(&planner.osu);

    added_beatmap(&planner, "1", &[Gamemode::Taiko, Gamemode::Osu]).await;

    assert_eq!(
        vec![BeatmapEvent {
            gamemodes: vec![Gamemode::Taiko, Gamemode::Osu],
            ..by_editor(BeatmapEventType::Added, planner.stored("1").date_added)
        }],
        history(&planner, "1").await
    );
}

#[tokio::test]
async fn should_keep_who_changed_the_note_or_the_status_only_when_it_changed() {
    let planner = history_planner().await;
    planner.save(beatmap("1")).await;
    let changes = changes(&planner);

    for _ in 0..2 {
        changes
            .update_beatmap_note(&login(), &id("1"), "Check the hitsounds")
            .await
            .unwrap();
    }
    for _ in 0..2 {
        changes
            .update_beatmap_status(&login(), &id("1"), BeatmapStatus::Graved)
            .await
            .unwrap();
    }

    let now = planner.now();
    assert_eq!(
        vec![
            by_editor(BeatmapEventType::NoteChanged, now),
            BeatmapEvent {
                status: Some(BeatmapStatus::Graved),
                ..by_editor(BeatmapEventType::StatusChanged, now)
            },
        ],
        history(&planner, "1").await
    );
}

#[tokio::test]
async fn should_keep_who_joined_left_or_replaced_a_nominator() {
    let planner = history_planner().await;
    planner.save(beatmap("1")).await;

    update_nominator(&planner, "0", "20", Gamemode::Osu).await;
    update_nominator(&planner, "20", "21", Gamemode::Osu).await;
    update_nominator(&planner, "21", "0", Gamemode::Osu).await;

    let at = planner.stored("1").date_updated;
    let event = |kind, nominator: &str, old: Option<&str>| BeatmapEvent {
        gamemodes: vec![Gamemode::Osu],
        nominator_id: Some(id(nominator)),
        old_nominator_id: old.map(id),
        ..by_editor(kind, at)
    };
    assert_eq!(
        vec![
            event(BeatmapEventType::NominatorJoined, "20", None),
            event(BeatmapEventType::NominatorReplaced, "21", Some("20")),
            event(BeatmapEventType::NominatorLeft, "21", None),
        ],
        history(&planner, "1").await
    );
}

#[tokio::test]
async fn should_keep_a_mode_that_was_added_or_removed_along_with_its_nominator() {
    let planner = history_planner().await;
    planner.save(beatmap("1")).await;

    update_nominator(&planner, "0", "20", Gamemode::Taiko).await;
    update_nominator(&planner, "20", "0", Gamemode::Taiko).await;

    let history = history(&planner, "1").await;
    assert_eq!(
        vec![
            BeatmapEventType::ModeAdded,
            BeatmapEventType::NominatorJoined,
            BeatmapEventType::NominatorLeft,
            BeatmapEventType::ModeRemoved,
        ],
        types(&history)
    );
    assert!(history.iter().all(|it| it.gamemodes == [Gamemode::Taiko]));
}

#[tokio::test]
async fn should_keep_nothing_when_an_open_spot_stays_open() {
    let planner = history_planner().await;
    planner.save(beatmap("1")).await;

    update_nominator(&planner, "0", "0", Gamemode::Osu).await;

    assert!(history(&planner, "1").await.is_empty());
}
