//! `OsuHttpClientRequestTest` of the Kotlin backend: the exact requests osu! gets, by sending them to a local server

mod fake_osu;

use std::sync::Arc;
use std::time::Duration;

use bnplanner::config::Osu;
use bnplanner::osu::model::{
    AuthToken, Beatmap, BeatmapSet, BeatmapsetEventType, CurrentNomination, Gamemode, Me, MeGroup,
};
use bnplanner::osu::{
    Failure, OsuClient, OsuError, OsuSettings, OsuWait, USERS_PER_CALL, form_encode,
};
use fake_osu::FakeOsu;
use jiff::Timestamp;
use jiff::civil::date;

const BACKGROUND: OsuWait = OsuWait::Background;

fn time(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn assert_token_request(osu: &FakeOsu, expected_body: serde_json::Value) {
    let requests = osu.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.line(), "POST /oauth/token");
    assert_eq!(
        request.header("Content-Type").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        request.header("Accept").as_deref(),
        Some("application/json")
    );
    assert_eq!(request.header("Authorization"), None);
    let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body, expected_body);
}

#[test]
fn should_use_osu_by_default() {
    let settings = OsuSettings::from_config(&Osu::default());
    assert_eq!(settings.base_url, "https://osu.ppy.sh");
    assert_eq!(settings.timeout, Duration::from_secs(10));
    assert_eq!(settings.min_request_interval, Duration::from_millis(250));
}

#[tokio::test]
async fn should_ask_a_token_of_the_planner_itself() {
    let osu = FakeOsu::start().await;
    osu.token("made-up-access", 86400);

    assert_eq!(
        osu.client().find_client_token().await,
        Some(AuthToken {
            token_type: "Bearer".to_owned(),
            expires_in: 86400,
            access_token: "made-up-access".to_owned(),
        })
    );
    assert_token_request(
        &osu,
        serde_json::json!({
            "client_id": 14229,
            "client_secret": "made-up-secret",
            "grant_type": "client_credentials",
            "scope": "public",
        }),
    );
}

#[tokio::test]
async fn should_get_no_token_when_osu_refuses() {
    let osu = FakeOsu::start().await;
    for status in [400, 401, 500] {
        osu.respond("POST /oauth/token", status, "{}");
        assert_eq!(osu.client().find_client_token().await, None);
    }
    osu.respond("POST /oauth/token", 200, "not json");
    assert_eq!(osu.client().find_client_token().await, None);

    // Without asking osu! when the client id can't be what osu! expects
    osu.clear_requests();
    let mut settings = osu.settings();
    settings.client_id = "not a number".to_owned();
    assert_eq!(OsuClient::new(settings).find_client_token().await, None);
    assert!(osu.requests().is_empty());
}

#[tokio::test]
async fn should_find_a_user() {
    let osu = FakeOsu::start().await;
    osu.user(
        5,
        "BN",
        r#"[{"id":28,"playmodes":["osu"],"identifier":"bng"},{"id":16}]"#,
    );

    assert_eq!(
        osu.client().find_user_with_id("token", 5, BACKGROUND).await,
        Ok(Some(Me {
            id: 5,
            username: "BN".to_owned(),
            groups: Some(vec![
                MeGroup {
                    id: 28,
                    playmodes: Some(vec!["osu".to_owned()]),
                },
                MeGroup {
                    id: 16,
                    playmodes: None,
                },
            ]),
        }))
    );
    assert_eq!(osu.calls(), vec!["GET /api/v2/users/5?key=id"]);
    let request = &osu.requests()[0];
    assert_eq!(
        request.header("Authorization").as_deref(),
        Some("Bearer token")
    );
    assert_eq!(request.body, "");
}

#[tokio::test]
async fn should_find_no_user_when_osu_does_not_know_them() {
    let osu = FakeOsu::start().await;
    assert_eq!(
        osu.client().find_user_with_id("token", 4, BACKGROUND).await,
        Ok(None)
    );
}

#[tokio::test]
async fn should_fail_to_find_a_user_when_osu_fails_or_gives_an_unexpected_answer() {
    let osu = FakeOsu::start().await;
    let client = osu.client();
    for status in [400, 401, 403, 500, 503] {
        osu.respond("GET /api/v2/users/5?key=id", status, "{}");
        let result = client.find_user_with_id("token", 5, BACKGROUND).await;
        assert!(
            matches!(result, Err(OsuError::Unavailable { .. })),
            "{status}: {result:?}"
        );
    }
    for body in ["", "not json", "{}"] {
        osu.respond("GET /api/v2/users/5?key=id", 200, body);
        let result = client.find_user_with_id("token", 5, BACKGROUND).await;
        assert!(
            matches!(result, Err(OsuError::Unavailable { .. })),
            "{body:?}: {result:?}"
        );
    }
}

#[tokio::test]
async fn should_fail_to_find_a_user_when_osu_keeps_refusing() {
    let osu = FakeOsu::start().await;
    osu.user(5, "BN", "[]");
    osu.refuse("GET /api/v2/users/5?key=id", 4, Some("0"));

    let result = osu
        .osu_client_without_waiting()
        .find_user_with_id("token", 5, BACKGROUND)
        .await;
    assert!(
        matches!(result, Err(OsuError::Unavailable { cause: Some(ref cause), .. }) if cause.is_too_many_requests()),
        "{result:?}"
    );
    assert_eq!(osu.requests().len(), 4);
}

fn beatmap_set() -> BeatmapSet {
    BeatmapSet {
        id: 1,
        title: "Title 1".to_owned(),
        artist: "Artist 1".to_owned(),
        creator: "Mapper".to_owned(),
        user_id: 10,
        current_nominations: vec![CurrentNomination {
            rulesets: Some(vec!["osu".to_owned(), "taiko".to_owned()]),
            reset: false,
            user_id: 5,
        }],
        ranked: 1,
        ranked_date: Some(time("2024-04-04T04:04:04Z")),
        last_updated: time("2024-05-06T07:08:09Z"),
        beatmaps: vec![Beatmap {
            total_length: 100,
            user_id: 10,
            mode: Gamemode::Osu,
            version: "Hard".to_owned(),
        }],
        nominations_summary: None,
    }
}

#[tokio::test]
async fn should_find_a_beatmap() {
    let osu = FakeOsu::start().await;
    osu.beatmap(
        1,
        1,
        Some("2024-04-04T04:04:04+00:00"),
        r#"[{"beatmapset_id":1,"rulesets":["osu","taiko"],"reset":false,"user_id":5}]"#,
        "null",
    );

    assert_eq!(
        osu.client()
            .find_beatmap_with_id("token", 1, BACKGROUND)
            .await,
        Ok(Some(beatmap_set()))
    );
    assert_eq!(osu.calls(), vec!["GET /api/v2/beatmapsets/1"]);
    assert_eq!(
        osu.requests()[0].header("Authorization").as_deref(),
        Some("Bearer token")
    );
}

#[tokio::test]
async fn should_find_a_beatmap_with_missing_details() {
    let osu = FakeOsu::start().await;
    osu.respond(
        "GET /api/v2/beatmapsets/1",
        200,
        r#"{"id":1,"title":"t","artist":"a","creator":"c","user_id":10,"ranked":-2,"last_updated":"2024-05-06T07:08:09Z"}"#,
    );

    assert_eq!(
        osu.client()
            .find_beatmap_with_id("token", 1, BACKGROUND)
            .await,
        Ok(Some(BeatmapSet {
            id: 1,
            title: "t".to_owned(),
            artist: "a".to_owned(),
            creator: "c".to_owned(),
            user_id: 10,
            current_nominations: Vec::new(),
            ranked: -2,
            ranked_date: None,
            last_updated: time("2024-05-06T07:08:09Z"),
            beatmaps: Vec::new(),
            nominations_summary: None,
        }))
    );
}

#[tokio::test]
async fn should_find_no_beatmap_when_osu_does_not_know_it() {
    let osu = FakeOsu::start().await;
    assert_eq!(
        osu.client()
            .find_beatmap_with_id("token", 4, BACKGROUND)
            .await,
        Ok(None)
    );
}

#[tokio::test]
async fn should_fail_to_find_a_beatmap_when_osu_fails_or_gives_an_unexpected_answer() {
    let osu = FakeOsu::start().await;
    osu.respond("GET /api/v2/beatmapsets/5", 500, "{}");
    osu.respond("GET /api/v2/beatmapsets/6", 200, "");
    osu.respond("GET /api/v2/beatmapsets/7", 200, "not json");
    osu.respond("GET /api/v2/beatmapsets/8", 200, "{}");
    osu.respond("GET /api/v2/beatmapsets/9", 403, "{}");
    let client = osu.client();

    for id in 5..=9 {
        let result = client.find_beatmap_with_id("token", id, BACKGROUND).await;
        assert!(
            matches!(result, Err(OsuError::Unavailable { .. })),
            "{id}: {result:?}"
        );
    }
}

#[tokio::test]
async fn should_tell_the_login_expired_when_osu_refuses_the_token_for_a_beatmap() {
    let osu = FakeOsu::start().await;
    osu.respond("GET /api/v2/beatmapsets/5", 401, "{}");

    assert_eq!(
        osu.client()
            .find_beatmap_with_id("token", 5, BACKGROUND)
            .await,
        Err(OsuError::LoginExpired)
    );
}

#[tokio::test]
async fn should_use_its_own_token_for_every_simultaneous_call() {
    let osu = FakeOsu::start().await;
    for id in 1..=8 {
        osu.user(id, "User", "[]");
    }
    let client = Arc::new(osu.client());

    let tasks: Vec<_> = (1..=8)
        .map(|id| {
            let client = client.clone();
            tokio::spawn(async move {
                for _ in 0..50 {
                    let token = format!("token{id}");
                    client
                        .find_user_with_id(&token, id, BACKGROUND)
                        .await
                        .unwrap()
                        .unwrap();
                }
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }

    let requests = osu.requests();
    assert_eq!(requests.len(), 400);
    assert!(requests.iter().all(|it| {
        let id = it
            .header("Authorization")
            .unwrap()
            .strip_prefix("Bearer token")
            .unwrap()
            .to_owned();
        it.uri.contains(&format!("/users/{id}?"))
    }));
}

#[tokio::test]
async fn should_give_up_when_osu_does_not_answer_in_time() {
    let osu = FakeOsu::start().await;
    osu.respond_slowly("GET /api/v2/beatmapsets/1", Duration::from_secs(5), "{}");
    let mut settings = osu.settings();
    settings.timeout = Duration::from_millis(200);
    let client = OsuClient::new(settings);

    let start = std::time::Instant::now();
    let result = client.find_beatmap_with_id("token", 1, BACKGROUND).await;
    assert!(
        matches!(result, Err(OsuError::Unavailable { cause: Some(Failure::Transport(ref text)), .. }) if text.contains("timed out")),
        "{result:?}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    // Not tried again, a timeout isn't "too many requests"
    assert_eq!(osu.requests().len(), 1);
}

#[tokio::test]
async fn should_fail_when_osu_cannot_be_reached() {
    // A port nobody listens on any more
    let url = {
        let osu = FakeOsu::start().await;
        osu.url.clone()
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let client = OsuClient::new(OsuSettings {
        base_url: url,
        client_id: "14229".to_owned(),
        client_secret: String::new(),
        min_request_interval: Duration::ZERO,
        timeout: Duration::from_millis(500),
    });

    let result = client.find_beatmap_with_id("token", 1, BACKGROUND).await;
    assert!(
        matches!(
            result,
            Err(OsuError::Unavailable {
                cause: Some(Failure::Transport(_)),
                ..
            })
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn should_ask_for_the_beatmap_events_of_every_type() {
    let osu = FakeOsu::start().await;
    osu.beatmapset_events(3, 200, r#"{"events":[]}"#);

    assert!(
        osu.client()
            .find_beatmapset_events("own", 3)
            .await
            .unwrap()
            .events
            .is_empty()
    );
    assert_eq!(
        osu.calls(),
        vec![format!(
            "GET /api/v2/beatmapsets/events?{}&page=3",
            FakeOsu::EVENT_TYPES
        )]
    );
}

#[tokio::test]
async fn should_ask_for_the_nominations_since_a_day() {
    let osu = FakeOsu::start().await;
    let client = osu.client();

    let result = client.find_nominations("own", date(2026, 10, 29), 2).await;
    assert!(result.is_err(), "unknown to the fake osu!");
    assert_eq!(
        osu.calls(),
        vec![
            "GET /api/v2/beatmapsets/events?types%5B%5D=nominate&min_date=2026-10-29&limit=50&page=2"
        ]
    );
    assert_eq!(
        osu.requests()[0].header("Authorization").as_deref(),
        Some("Bearer own")
    );
}

#[tokio::test]
async fn should_ask_for_one_type_of_events_between_two_days() {
    let osu = FakeOsu::start().await;
    osu.respond(
        "GET /api/v2/beatmapsets/events?types[]=disqualify&min_date=2020-01-01&max_date=2020-01-31&limit=50&page=1",
        200,
        r#"{"events":[{"id":5,"type":"disqualify","comment":"Broken timing","created_at":"2020-01-02T00:00:00+00:00","user_id":3,"beatmapset":{"id":7}}]}"#,
    );

    let events = osu
        .client()
        .find_nomination_history(
            "own",
            date(2020, 1, 1),
            date(2020, 1, 31),
            BeatmapsetEventType::Disqualify,
            1,
        )
        .await
        .unwrap()
        .events;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind(), Some(BeatmapsetEventType::Disqualify));
    assert_eq!(events[0].comment.as_ref().unwrap().modes, None);
    assert_eq!(
        osu.calls(),
        vec![
            "GET /api/v2/beatmapsets/events?types%5B%5D=disqualify&min_date=2020-01-01&max_date=2020-01-31&limit=50&page=1"
        ]
    );
}

#[tokio::test]
async fn should_search_ranked_beatmap_sets_with_the_cursor_exactly_as_osu_gave_it() {
    let osu = FakeOsu::start().await;
    let client = osu.client();

    let _ = client.search_ranked_beatmapsets("own", None, None).await;
    let _ = client
        .search_ranked_beatmapsets(
            "own",
            Some(date(2015, 3, 1)),
            Some("eyJhcHByb3ZlZF9kYXRlIjoxNDI1MTY4MDAwMDAwfQ=="),
        )
        .await;
    let _ = client
        .search_ranked_beatmapsets("own", None, Some("a b+c/d&e~f*g"))
        .await;

    assert_eq!(
        osu.calls(),
        vec![
            "GET /api/v2/beatmapsets/search?s=ranked&sort=ranked_asc&nsfw=true",
            "GET /api/v2/beatmapsets/search?s=ranked&sort=ranked_asc&nsfw=true&q=ranked%3E%3D2015-03-01\
&cursor_string=eyJhcHByb3ZlZF9kYXRlIjoxNDI1MTY4MDAwMDAwfQ%3D%3D",
            "GET /api/v2/beatmapsets/search?s=ranked&sort=ranked_asc&nsfw=true&cursor_string=a+b%2Bc%2Fd%26e%7Ef*g",
        ]
    );
    assert_eq!(
        osu.requests()[0].header("Accept").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        osu.requests()[0].header("Authorization").as_deref(),
        Some("Bearer own")
    );
}

#[tokio::test]
async fn should_read_a_search_page() {
    let osu = FakeOsu::start().await;
    osu.respond(
        "GET /api/v2/beatmapsets/search?s=ranked&sort=ranked_asc&nsfw=true",
        200,
        r#"{"beatmapsets":[{"id":1,"title":"t","artist":"a","creator":"c","user_id":"10","ranked":1,
"ranked_date":"2007-10-06T17:46:31Z","last_updated":"2007-10-06T17:46:31Z","nominations_summary":{"current":0}}],
"cursor_string":"next","total":5}"#,
    );

    let page = osu
        .client()
        .search_ranked_beatmapsets("own", None, None)
        .await
        .unwrap();
    assert_eq!(page.cursor_string.as_deref(), Some("next"));
    assert_eq!(page.beatmapsets[0].user_id, 10);
    assert_eq!(
        page.beatmapsets[0]
            .nominations_summary
            .as_ref()
            .unwrap()
            .current,
        Some(0)
    );
}

#[test]
fn should_encode_like_java() {
    assert_eq!(form_encode("ranked>=2015-03-01"), "ranked%3E%3D2015-03-01");
    assert_eq!(form_encode("a b.c-d*e_f~g"), "a+b.c-d*e_f%7Eg");
    assert_eq!(form_encode("é"), "%C3%A9");
}

#[tokio::test]
async fn should_find_many_users_at_once() {
    let osu = FakeOsu::start().await;
    osu.user(1, "One", "[]");
    osu.user(3, "Three", "[]");
    let client = osu.client();

    let users = client.find_users_with_ids("own", &[1, 2, 3]).await.unwrap();
    assert_eq!(users.iter().map(|it| it.id).collect::<Vec<_>>(), vec![1, 3]);
    assert_eq!(
        osu.calls(),
        vec!["GET /api/v2/users?ids%5B%5D=1&ids%5B%5D=2&ids%5B%5D=3"]
    );

    osu.clear_requests();
    assert_eq!(client.find_users_with_ids("own", &[]).await, Ok(Vec::new()));
    assert!(osu.requests().is_empty());

    osu.respond("GET /api/v2/users?ids[]=4", 500, "{}");
    assert!(client.find_users_with_ids("own", &[4]).await.is_err());
}

#[tokio::test]
#[should_panic(expected = "at most 50 users")]
async fn should_not_ask_for_more_users_than_osu_gives() {
    let osu = FakeOsu::start().await;
    let ids: Vec<u32> = (1..=USERS_PER_CALL as u32 + 1).collect();
    let _ = osu.client().find_users_with_ids("own", &ids).await;
}

#[tokio::test]
async fn should_find_the_members_of_a_group() {
    let osu = FakeOsu::with_contract().await;
    let client = osu.client();

    assert_eq!(
        client.find_group_members(28).await,
        Ok(vec![2, 12, 14, 700])
    );
    assert_eq!(client.find_group_members(7).await, Ok(vec![3, 13]));
    assert_eq!(osu.calls(), vec!["GET /groups/28", "GET /groups/7"]);
    let request = &osu.requests()[0];
    assert_eq!(request.header("Accept").as_deref(), Some("text/html"));
    assert_eq!(request.header("Authorization"), None);
}

#[tokio::test]
async fn should_fail_to_find_the_members_of_a_group_when_the_page_changed() {
    let osu = FakeOsu::start().await;
    osu.respond(
        "GET /groups/28",
        200,
        "<html><body>No users here</body></html>",
    );
    osu.respond(
        "GET /groups/32",
        200,
        r#"<script id="json-users" type="application/json">not json</script>"#,
    );
    let client = osu.client();

    assert!(matches!(
        client.find_group_members(28).await,
        Err(OsuError::Unavailable { cause: None, .. })
    ));
    assert!(client.find_group_members(32).await.is_err());
    assert!(
        client.find_group_members(7).await.is_err(),
        "unknown to the fake osu!"
    );
}

#[tokio::test]
async fn should_find_the_history_of_a_group_page_by_page() {
    let osu = FakeOsu::with_contract().await;
    let client = osu.client();

    let first = client.find_group_history(28, None).await.unwrap();
    assert_eq!(first.events[0].user_id, Some(700));
    let second = client
        .find_group_history(28, first.cursor_string.as_deref())
        .await
        .unwrap();
    assert!(second.events.is_empty());
    assert_eq!(second.cursor_string, None);
    assert_eq!(
        osu.calls(),
        vec![
            "GET /groups/history?group_id=28",
            "GET /groups/history?group_id=28&cursor_string=next-28"
        ]
    );
    assert_eq!(
        osu.requests()[0].header("Accept").as_deref(),
        Some("application/json")
    );
}

trait WithoutWaiting {
    fn osu_client_without_waiting(&self) -> OsuClient;
}

impl WithoutWaiting for FakeOsu {
    /// On a clock that doesn't wait, for answers that would make it wait
    fn osu_client_without_waiting(&self) -> OsuClient {
        OsuClient::with_clock(
            self.settings(),
            Arc::new(bnplanner::osu::FakeClock::new(Timestamp::UNIX_EPOCH)),
        )
    }
}
