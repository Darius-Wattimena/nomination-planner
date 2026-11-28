//! The planner's own token of `OsuService` (not tested on its own in the Kotlin backend)

mod fake_osu;

use std::sync::Arc;
use std::time::Duration;

use bnplanner::osu::{FakeClock, OsuClient, OsuService};
use fake_osu::FakeOsu;
use jiff::Timestamp;

fn service(osu: &FakeOsu) -> (OsuService, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(
        "2026-11-26T19:00:00Z".parse::<Timestamp>().unwrap(),
    ));
    let client = Arc::new(OsuClient::with_clock(osu.settings(), clock.clone()));
    (OsuService::new(client, clock.clone()), clock)
}

#[tokio::test]
async fn should_keep_the_token_until_five_minutes_before_it_expires() {
    let osu = FakeOsu::start().await;
    osu.token("first", 3600);
    let (service, clock) = service(&osu);

    assert_eq!(service.find_client_token().await.as_deref(), Some("first"));
    osu.token("second", 3600);
    clock.advance(Duration::from_secs(3600 - 5 * 60 - 1));
    assert_eq!(service.find_client_token().await.as_deref(), Some("first"));
    assert_eq!(osu.requests().len(), 1);

    clock.advance(Duration::from_secs(1));
    assert_eq!(service.find_client_token().await.as_deref(), Some("second"));
    assert_eq!(osu.calls(), vec!["POST /oauth/token", "POST /oauth/token"]);
}

#[tokio::test]
async fn should_ask_again_after_osu_gave_no_token() {
    let osu = FakeOsu::start().await;
    osu.respond("POST /oauth/token", 500, "{}");
    let (service, _) = service(&osu);

    assert_eq!(service.find_client_token().await, None);
    osu.token("now", 86400);
    assert_eq!(service.find_client_token().await.as_deref(), Some("now"));
    assert_eq!(osu.requests().len(), 2);
}

#[tokio::test]
async fn should_ask_once_for_tasks_asking_at_the_same_time() {
    let osu = FakeOsu::start().await;
    osu.respond_slowly(
        "POST /oauth/token",
        Duration::from_millis(100),
        FakeOsu::token_body("shared", "refresh", 86400),
    );
    let (service, _) = service(&osu);
    let service = Arc::new(service);

    let tasks: Vec<_> = (0..5)
        .map(|_| {
            let service = service.clone();
            tokio::spawn(async move { service.find_client_token().await })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await.unwrap().as_deref(), Some("shared"));
    }
    assert_eq!(osu.requests().len(), 1);
}
