//! `OsuRateLimitTest` of the Kotlin backend

mod fake_osu;

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bnplanner::config::Osu;
use bnplanner::osu::{Clock, Failure, FakeClock, OsuClient, OsuWait, RateLimit};
use fake_osu::FakeOsu;
use jiff::Timestamp;

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(Timestamp::from_millisecond(1_000).unwrap()))
}

fn too_many_requests(retry_after: Option<&str>) -> Failure {
    Failure::Status {
        status: 429,
        retry_after: retry_after.map(str::to_owned),
    }
}

/// A block that gives these answers in turn
fn answers<T: Clone>(
    answers: Vec<Result<T, Failure>>,
) -> impl FnMut() -> std::future::Ready<Result<T, Failure>> {
    let mut answers = VecDeque::from(answers);
    move || {
        std::future::ready(
            answers
                .pop_front()
                .expect("asked no more often than answered"),
        )
    }
}

fn ok() -> std::future::Ready<Result<(), Failure>> {
    std::future::ready(Ok(()))
}

#[tokio::test]
async fn should_keep_calls_apart() {
    let clock = clock();
    let limit = RateLimit::new(Duration::from_millis(250), clock.clone());

    for _ in 0..3 {
        limit.call("call", None, ok).await.unwrap();
    }
    assert_eq!(clock.sleeps(), vec![250, 250]);

    // Enough time passed already
    clock.advance(Duration::from_secs(1));
    limit.call("call", None, ok).await.unwrap();
    assert_eq!(clock.sleeps(), vec![250, 250]);
}

#[tokio::test]
async fn should_wait_as_long_as_osu_asks_and_then_try_again() {
    let clock = clock();
    let limit = RateLimit::new(Duration::ZERO, clock.clone());
    let block = answers(vec![
        Err(too_many_requests(Some("7"))),
        Err(too_many_requests(Some(" 2 "))),
        Ok("done"),
    ]);

    assert_eq!(limit.call("call", None, block).await, Ok("done"));
    assert_eq!(clock.sleeps(), vec![7_000, 2_000]);
}

#[tokio::test]
async fn should_wait_longer_every_time_when_osu_doesnt_say_how_long() {
    let clock = clock();
    let limit = RateLimit::new(Duration::ZERO, clock.clone());

    let result = limit
        .call("call", None, || {
            std::future::ready(Err::<(), _>(too_many_requests(None)))
        })
        .await;
    assert_eq!(result, Err(too_many_requests(None)));
    assert_eq!(clock.sleeps(), vec![10_000, 20_000, 40_000]);

    clock.clear_sleeps();
    let wrong = ["soon", "-5", ""];
    let mut attempt = 0;
    let result = limit
        .call("call", None, || {
            let answer = too_many_requests(Some(wrong[attempt % 3]));
            attempt += 1;
            std::future::ready(Err::<(), _>(answer))
        })
        .await;
    assert!(result.unwrap_err().is_too_many_requests());
    assert_eq!(clock.sleeps(), vec![10_000, 20_000, 40_000]);
}

#[test]
fn should_not_wait_longer_than_a_minute_when_osu_doesnt_say_or_five_when_it_asks_for_more() {
    assert_eq!(RateLimit::find_wait(None, 5), Duration::from_secs(60));
    assert_eq!(
        RateLimit::find_wait(Some("3600"), 0),
        Duration::from_secs(300)
    );
    assert_eq!(RateLimit::find_wait(None, 100), Duration::from_secs(60));
    assert_eq!(RateLimit::find_wait(Some("0"), 2), Duration::ZERO);
}

#[tokio::test]
async fn should_make_others_wait_as_well() {
    let clock = clock();
    let limit = Arc::new(RateLimit::new(Duration::ZERO, clock.clone()));

    limit
        .call(
            "first",
            None,
            answers(vec![Err(too_many_requests(Some("4"))), Ok(())]),
        )
        .await
        .unwrap();
    assert_eq!(clock.sleeps(), vec![4_000]);

    // osu! refused one call, so the call of someone else waits as well, without being refused itself
    let frozen = Arc::new(FakeClock::frozen(clock.now()));
    let limit = RateLimit::new(Duration::ZERO, frozen.clone());
    limit
        .call(
            "first",
            None,
            answers(vec![Err(too_many_requests(Some("4"))), Ok(())]),
        )
        .await
        .unwrap();
    frozen.clear_sleeps();
    limit.call("second", None, ok).await.unwrap();
    assert_eq!(frozen.sleeps(), vec![4_000]);
}

#[tokio::test]
async fn should_give_up_instead_of_keeping_someone_waiting_long() {
    let clock = clock();
    let limit = RateLimit::new(Duration::from_millis(250), clock.clone());
    let mut block = answers(vec![
        Err(too_many_requests(Some("2"))),
        Err(too_many_requests(Some("4"))),
        Ok("done"),
    ]);

    // Waiting 2 seconds is fine, but not 6 in total
    let result = limit
        .call("call", Some(Duration::from_secs(5)), &mut block)
        .await;
    let Err(Failure::GaveUp { refused, .. }) = result else {
        panic!("gives up, not {result:?}");
    };
    assert_eq!(refused.as_deref(), Some(&too_many_requests(Some("4"))));
    assert_eq!(clock.sleeps(), vec![2_000]);

    // Others wait as long as osu! asked, the turn that was given up is not wasted
    assert_eq!(limit.call("background", None, &mut block).await, Ok("done"));
    assert_eq!(clock.sleeps(), vec![2_000, 4_000]);
}

#[tokio::test]
async fn should_give_up_right_away_when_everyone_has_to_wait_long() {
    // Another task is still waiting, as time doesn't pass
    let clock = Arc::new(FakeClock::frozen(
        Timestamp::from_millisecond(1_000).unwrap(),
    ));
    let limit = RateLimit::new(Duration::ZERO, clock.clone());
    let calls = AtomicU32::new(0);

    let mut refused = false;
    limit
        .call("background", None, || {
            calls.fetch_add(1, Ordering::Relaxed);
            let answer = if refused {
                Ok(())
            } else {
                refused = true;
                Err(too_many_requests(Some("60")))
            };
            std::future::ready(answer)
        })
        .await
        .unwrap();
    clock.clear_sleeps();

    let result = limit
        .call("call", OsuWait::Request.max_wait(), || {
            calls.fetch_add(1, Ordering::Relaxed);
            ok()
        })
        .await;
    assert!(
        matches!(result, Err(Failure::GaveUp { refused: None, .. })),
        "{result:?}"
    );
    assert_eq!(clock.sleeps(), Vec::<u64>::new());
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(OsuWait::Background.max_wait(), None);
    assert_eq!(OsuWait::Request.max_wait(), Some(Duration::from_secs(5)));
}

#[tokio::test]
async fn should_not_retry_other_errors() {
    let clock = clock();
    let limit = RateLimit::new(Duration::ZERO, clock.clone());
    let calls = AtomicU32::new(0);

    for broken in [
        Failure::Transport("broken".to_owned()),
        Failure::Status {
            status: 500,
            retry_after: Some("1".to_owned()),
        },
    ] {
        let result = limit
            .call("call", None, || {
                calls.fetch_add(1, Ordering::Relaxed);
                std::future::ready(Err::<(), _>(broken.clone()))
            })
            .await;
        assert_eq!(result, Err(broken));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(clock.sleeps(), Vec::<u64>::new());
}

#[tokio::test]
async fn should_retry_every_call_to_osu() {
    let osu = FakeOsu::start().await;
    osu.respond(
        "GET /api/v2/users/5?key=id",
        200,
        r#"{"id":5,"username":"BN"}"#,
    );
    osu.refuse("GET /api/v2/users/5?key=id", 2, Some("1"));
    osu.respond(
        "GET /groups/history?group_id=28",
        200,
        r#"{"events":[],"cursor_string":null}"#,
    );
    osu.refuse("GET /groups/history?group_id=28", 1, None);
    osu.refuse("POST /oauth/token", 4, None);
    let clock = clock();
    let client = OsuClient::with_clock(osu.settings(), clock.clone());

    let user = client
        .find_user_with_id("token", 5, OsuWait::Background)
        .await;
    assert_eq!(user.unwrap().unwrap().username, "BN");
    assert!(
        client
            .find_group_history(28, None)
            .await
            .unwrap()
            .events
            .is_empty()
    );
    assert_eq!(client.find_client_token().await, None);
    assert_eq!(
        clock.sleeps(),
        vec![1_000, 1_000, 10_000, 10_000, 20_000, 40_000]
    );
    assert_eq!(osu.requests().len(), 3 + 2 + 4);
}

#[test]
fn should_keep_calls_a_quarter_of_a_second_apart_by_default() {
    assert_eq!(Osu::default().min_request_interval_millis, 250);
}

#[tokio::test]
async fn should_keep_calls_apart_on_the_real_clock() {
    let osu = FakeOsu::start().await;
    osu.user(5, "BN", "[]");
    let mut settings = osu.settings();
    settings.min_request_interval = Duration::from_millis(100);
    let client = Arc::new(OsuClient::new(settings));

    let start = std::time::Instant::now();
    let tasks: Vec<_> = (0..4)
        .map(|_| {
            let client = client.clone();
            tokio::spawn(async move {
                client
                    .find_user_with_id("token", 5, OsuWait::Background)
                    .await
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap().unwrap();
    }

    // Four calls of tasks at the same time: the last one goes at least 300 ms after the first
    assert!(
        start.elapsed() >= Duration::from_millis(300),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(osu.requests().len(), 4);
}
