//! `/actuator/health`, as Spring's actuator answers it with `show-details: never`.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use bnplanner::routes::{self, AppState};
use bnplanner::store;
use common::{TestDb, test_mongo};
use http_body_util::BodyExt;
use mongodb::bson::doc;
use tower::ServiceExt;

async fn get_health(state: AppState, accept: Option<&str>) -> (StatusCode, String, String) {
    let mut request = Request::get("/actuator/health");
    if let Some(accept) = accept {
        request = request.header(header::ACCEPT, accept);
    }
    let response = routes::router(state)
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response.headers()[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .to_string();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        content_type,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

#[tokio::test]
async fn up_when_mongodb_answers() {
    let test_db = TestDb::new().await;

    let (status, content_type, body) = get_health(test_db.state(), None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, r#"{"status":"UP"}"#);
    assert_eq!(content_type, "application/vnd.spring-boot.actuator.v3+json");
}

#[tokio::test]
async fn plain_json_when_asked_for() {
    let test_db = TestDb::new().await;

    let (_, content_type, body) = get_health(test_db.state(), Some("application/json")).await;

    assert_eq!(content_type, "application/json");
    assert_eq!(body, r#"{"status":"UP"}"#);
}

#[tokio::test]
async fn down_when_mongodb_cant_be_reached() {
    // Nothing listens on the port of a listener that was just closed
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut mongo = test_mongo();
    mongo.host = "127.0.0.1".into();
    mongo.port = port;
    let db = store::connect(&mongo).await.unwrap();

    let (status, _, body) = get_health(AppState { db }, None).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, r#"{"status":"DOWN"}"#);
}

#[tokio::test]
async fn a_test_database_is_dropped_afterwards() {
    let test_db = TestDb::new().await;
    let name = test_db.name().to_string();
    test_db
        .db
        .collection("things")
        .insert_one(doc! { "a": 1 })
        .await
        .unwrap();
    let client = test_db.db.client().clone();
    assert!(client.list_database_names().await.unwrap().contains(&name));

    drop(test_db);

    assert!(!client.list_database_names().await.unwrap().contains(&name));
}

#[tokio::test]
async fn a_username_without_a_password_is_refused() {
    let mut mongo = test_mongo();
    mongo.username = "planner".into();

    let error = store::connect(&mongo).await.unwrap_err();

    assert!(error.to_string().contains("mongodb.password"), "{error}");
}
