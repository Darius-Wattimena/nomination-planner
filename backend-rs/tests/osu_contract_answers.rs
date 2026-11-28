//! Every answer of the fake osu! of the recorded contract (`contract/osu/`) is read the way the planner asks for it

mod fake_osu;

use bnplanner::osu::model::{BeatmapSet, BeatmapsetEvents, Gamemode, GroupHistory, Me};
use bnplanner::osu::{OsuError, OsuWait};
use fake_osu::{FakeOsu, contract_answers};
use jiff::tz::Offset;
use jiff::{Timestamp, ToSpan};

const BACKGROUND: OsuWait = OsuWait::Background;

/// Every request line of a file of `contract/osu/`, with its status
fn requests(name: &str, replacements: &[(&str, &str)]) -> Vec<(String, u16)> {
    let text = std::fs::read_to_string(FakeOsu::contract_dir().join("osu").join(name)).unwrap();
    contract_answers(&text, replacements)
        .into_iter()
        .map(|(request, status, _)| (request, status))
        .collect()
}

fn number_after<'a>(line: &'a str, prefix: &str) -> &'a str {
    line.strip_prefix(prefix)
        .unwrap()
        .split('?')
        .next()
        .unwrap()
}

#[tokio::test]
async fn should_read_every_beatmap_set() {
    let osu = FakeOsu::with_contract().await;
    let client = osu.client();
    let mut read = 0;

    for (request, status) in requests("beatmapsets.json", &[]) {
        let id: u32 = number_after(&request, "GET /api/v2/beatmapsets/")
            .parse()
            .unwrap();
        let found = client
            .find_beatmap_with_id("client-token", id, BACKGROUND)
            .await;
        match status {
            200 => {
                let beatmap_set: BeatmapSet = found.unwrap().unwrap();
                assert_eq!(beatmap_set.id, id);
                assert!(!beatmap_set.beatmaps.is_empty());
                read += 1;
            }
            _ => assert!(
                matches!(found, Err(OsuError::Unavailable { .. })),
                "{request}: {found:?}"
            ),
        }
    }
    assert_eq!(read, 7);

    let hybrid = client
        .find_beatmap_with_id("client-token", 500, BACKGROUND)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        hybrid.beatmaps.iter().map(|it| it.mode).collect::<Vec<_>>(),
        vec![Gamemode::Osu, Gamemode::Taiko]
    );
    assert_eq!(hybrid.nominations_summary.unwrap().current, Some(0));
    let reset = client
        .find_beatmap_with_id("client-token", 105, BACKGROUND)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reset
            .current_nominations
            .iter()
            .map(|it| it.user_id)
            .collect::<Vec<_>>(),
        vec![12, 602]
    );
    let milliseconds = client
        .find_beatmap_with_id("client-token", 107, BACKGROUND)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        milliseconds.last_updated,
        "2024-02-02T11:12:13.456Z".parse::<Timestamp>().unwrap()
    );
    let without_summary = client
        .find_beatmap_with_id("client-token", 503, BACKGROUND)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(without_summary.nominations_summary, None);
}

#[tokio::test]
async fn should_read_every_user() {
    let osu = FakeOsu::with_contract().await;
    let client = osu.client();

    for (request, status) in requests("users.json", &[]) {
        let id: u32 = number_after(&request, "GET /api/v2/users/")
            .parse()
            .unwrap();
        let found = client
            .find_user_with_id("client-token", id, BACKGROUND)
            .await;
        match status {
            200 => assert_eq!(found.unwrap().unwrap().id, id),
            404 => assert_eq!(found, Ok(None)),
            _ => panic!("{request} answers {status}"),
        }
    }

    let nat: Me = client
        .find_user_with_id("client-token", 13, BACKGROUND)
        .await
        .unwrap()
        .unwrap();
    let groups = nat.groups.unwrap();
    assert_eq!(groups[0].playmodes, Some(Vec::new()));
    assert_eq!(groups[1].playmodes, None);
}

#[tokio::test]
async fn should_read_the_nominations_of_the_last_30_days() {
    let osu = FakeOsu::with_contract().await;
    let today = Offset::UTC.to_datetime(Timestamp::now()).date();
    let since = today.checked_sub(30.days()).unwrap();

    let events: BeatmapsetEvents = osu
        .client()
        .find_nominations("client-token", since, 1)
        .await
        .unwrap();
    assert_eq!(
        events.events.iter().map(|it| it.id).collect::<Vec<_>>(),
        vec![9002, 9001, 9000]
    );
    assert_eq!(
        events.events[2].comment.as_ref().unwrap().modes,
        Some(vec!["mania".to_owned()])
    );
    assert_eq!(events.events[0].beatmapset.as_ref().unwrap().id, 900);
}

#[tokio::test]
async fn should_read_every_group() {
    let osu = FakeOsu::with_contract().await;
    let client = osu.client();

    for (request, _) in requests("groups.json", &[]) {
        if let Some(query) = request.strip_prefix("GET /groups/history?group_id=") {
            let (group, cursor) = match query.split_once("&cursor_string=") {
                Some((group, cursor)) => (group, Some(cursor)),
                None => (query, None),
            };
            let history: GroupHistory = client
                .find_group_history(group.parse().unwrap(), cursor)
                .await
                .unwrap();
            assert!(
                history
                    .events
                    .iter()
                    .all(|it| it.group_id.to_string() == group)
            );
        } else {
            let group: u32 = number_after(&request, "GET /groups/").parse().unwrap();
            assert!(!client.find_group_members(group).await.unwrap().is_empty());
        }
    }
    assert_eq!(osu.requests().len(), requests("groups.json", &[]).len());
}

#[tokio::test]
async fn should_read_the_token_of_the_planner_and_of_a_login() {
    let osu = FakeOsu::with_contract().await;
    let client = osu.client();
    assert_eq!(
        client.find_client_token().await.unwrap().access_token,
        "client-token"
    );

    osu.load_contract("login.json", &[("{osuId}", "2")]);
    assert_eq!(
        client.find_client_token().await.unwrap().access_token,
        "access-2"
    );
    // The id of who logged in is text in the recorded answer
    let me: Me =
        serde_json::from_str(&client.get("/me", "access-2", BACKGROUND).await.unwrap()).unwrap();
    assert_eq!(me.id, 2);
    // The user lookup during a login answers 503
    assert!(
        client
            .find_user_with_id("access-2", 2, BACKGROUND)
            .await
            .is_err()
    );
}
