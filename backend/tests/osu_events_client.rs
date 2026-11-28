//! `OsuEventsClientTest` of the Kotlin backend: reading the recorded answers of osu!, and what is left out of them

mod fake_osu;

use bnplanner::osu::model::{
    BeatmapsetEvent, BeatmapsetEventType, Comment, EventBeatmapset, GroupEvent, GroupEventType,
    GroupHistory,
};
use fake_osu::FakeOsu;
use jiff::Timestamp;

fn time(text: &str) -> Timestamp {
    text.parse().unwrap()
}

#[tokio::test]
async fn should_read_the_beatmap_events_of_osu() {
    let osu = FakeOsu::start().await;
    osu.beatmapset_events(2, 200, FakeOsu::sample("beatmapset-events.json"));

    let events = osu
        .client()
        .find_beatmapset_events("own", 2)
        .await
        .unwrap()
        .events;

    assert_eq!(
        events.iter().map(|it| it.id).collect::<Vec<_>>(),
        vec![
            8058989, 8058988, 8058785, 8057494, 8057493, 8057492, 8057491, 8057264
        ]
    );
    assert_eq!(
        events[1],
        BeatmapsetEvent {
            id: 8058988,
            event_type: "nominate".to_owned(),
            comment: Some(Comment {
                modes: Some(vec!["mania".to_owned()]),
                ..Comment::default()
            }),
            created_at: time("2026-11-26T18:51:07Z"),
            user_id: Some(34587251),
            beatmapset: Some(EventBeatmapset { id: 2527957 }),
        }
    );
    assert_eq!(
        events[6].comment,
        Some(Comment {
            beatmap_discussion_id: Some(5887075),
            ..Comment::default()
        })
    );
    let mut kinds = Vec::new();
    for kind in events.iter().filter_map(BeatmapsetEvent::kind) {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    assert_eq!(
        kinds,
        vec![
            BeatmapsetEventType::Qualify,
            BeatmapsetEventType::Nominate,
            BeatmapsetEventType::Rank,
            BeatmapsetEventType::NominationResetReceived,
            BeatmapsetEventType::Disqualify,
            BeatmapsetEventType::NominationReset,
        ]
    );
    assert_eq!(
        osu.requests()[0].header("Authorization").as_deref(),
        Some("Bearer own")
    );
}

#[tokio::test]
async fn should_read_what_osu_may_leave_out_of_beatmap_events() {
    let osu = FakeOsu::start().await;
    let client = osu.client();
    osu.beatmapset_events(
        1,
        200,
        r#"{"events":[{"id":1,"type":"love","created_at":"2026-11-26T18:51:07Z"}]}"#,
    );
    let events = client
        .find_beatmapset_events("own", 1)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events,
        vec![BeatmapsetEvent {
            id: 1,
            event_type: "love".to_owned(),
            comment: None,
            created_at: time("2026-11-26T18:51:07Z"),
            user_id: None,
            beatmapset: None,
        }]
    );
    assert_eq!(events[0].kind(), None);

    osu.beatmapset_events(1, 200, "{}");
    assert!(
        client
            .find_beatmapset_events("own", 1)
            .await
            .unwrap()
            .events
            .is_empty()
    );
    osu.beatmapset_events(1, 200, r#"{"events":null}"#);
    assert!(
        client
            .find_beatmapset_events("own", 1)
            .await
            .unwrap()
            .events
            .is_empty()
    );
}

#[tokio::test]
async fn should_read_a_comment_that_is_only_a_text() {
    let osu = FakeOsu::start().await;
    osu.beatmapset_events(
        1,
        200,
        r#"{"events":[
            {"id":3,"type":"disqualify","comment":"Unsnapped notes","created_at":"2014-02-03T04:05:06+00:00","user_id":"3","beatmapset":{"id":"12"}},
            {"id":2,"type":"nomination_reset","comment":{"beatmap_discussion_id":5,"modes":null},"created_at":"2014-02-03T04:05:06Z"},
            {"id":1,"type":"nominate","comment":null,"created_at":"2014-02-03T04:05:06Z"}
        ]}"#,
    );

    let events = osu
        .client()
        .find_beatmapset_events("own", 1)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .map(|it| it.comment.clone())
            .collect::<Vec<_>>(),
        vec![
            // An old event's whole comment is its reason
            Some(Comment {
                reason: Some("Unsnapped notes".to_owned()),
                ..Comment::default()
            }),
            Some(Comment {
                beatmap_discussion_id: Some(5),
                ..Comment::default()
            }),
            None
        ]
    );
    assert_eq!(events[0].user_id, Some(3));
    assert_eq!(events[0].beatmapset, Some(EventBeatmapset { id: 12 }));
}

#[tokio::test]
async fn should_read_the_group_history_of_osu() {
    let osu = FakeOsu::start().await;
    osu.group_history(28, None, 200, FakeOsu::sample("group-history-28.json"));

    let history = osu.client().find_group_history(28, None).await.unwrap();

    assert_eq!(history.cursor_string.as_deref(), Some("eyJpZCI6MzU3OH0"));
    assert_eq!(
        history.events.last(),
        Some(&GroupEvent {
            id: 3710,
            event_type: "user_add_playmodes".to_owned(),
            group_id: 28,
            user_id: Some(37783133),
            user_name: Some("nai_".to_owned()),
            group_name: Some("Beatmap Nominators".to_owned()),
            playmodes: Some(vec!["mania".to_owned()]),
            created_at: time("2026-11-22T13:48:20Z"),
        })
    );
    assert_eq!(
        history
            .events
            .iter()
            .take(3)
            .map(GroupEvent::kind)
            .collect::<Vec<_>>(),
        vec![
            None,
            Some(GroupEventType::UserAdd),
            Some(GroupEventType::UserRemove)
        ]
    );
}

#[tokio::test]
async fn should_read_what_osu_may_leave_out_of_the_group_history() {
    let osu = FakeOsu::start().await;
    let client = osu.client();
    osu.group_history(
        28,
        None,
        200,
        r#"{"events":[{"id":1,"type":"user_remove","group_id":28,"created_at":"2026-11-24T19:51:17Z"}]}"#,
    );
    assert_eq!(
        client.find_group_history(28, None).await.unwrap(),
        GroupHistory {
            events: vec![GroupEvent {
                id: 1,
                event_type: "user_remove".to_owned(),
                group_id: 28,
                user_id: None,
                user_name: None,
                group_name: None,
                playmodes: None,
                created_at: time("2026-11-24T19:51:17Z"),
            }],
            cursor_string: None,
        }
    );

    osu.group_history(28, None, 200, "{}");
    assert_eq!(
        client.find_group_history(28, None).await.unwrap(),
        GroupHistory::default()
    );
}
