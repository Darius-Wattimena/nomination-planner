//! `/actuator/health`, answering like Spring's actuator with `show-details: never`: only whether MongoDB answers.

use std::time::Duration;

use axum::extract::State;
use axum::http::header::{ACCEPT, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use mongodb::bson::doc;

use super::AppState;

/// How long MongoDB gets to answer, below the timeout of the load balancer's health check.
const TIMEOUT: Duration = Duration::from_secs(3);

/// What Spring answers with unless JSON is asked for.
const ACTUATOR_JSON: &str = "application/vnd.spring-boot.actuator.v3+json";

pub async fn health(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let up = match tokio::time::timeout(TIMEOUT, state.db.run_command(doc! { "ping": 1 })).await {
        Ok(Ok(_)) => true,
        Ok(Err(error)) => {
            tracing::warn!("MongoDB can't be reached: {error}");
            false
        }
        Err(_) => {
            tracing::warn!("MongoDB didn't answer within {} seconds", TIMEOUT.as_secs());
            false
        }
    };

    let (status, body) = if up {
        (StatusCode::OK, r#"{"status":"UP"}"#)
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, r#"{"status":"DOWN"}"#)
    };
    ([(CONTENT_TYPE, content_type(&headers))], (status, body)).into_response()
}

/// Spring prefers its own type, and answers with plain JSON only when that's asked for and its own type isn't.
fn content_type(headers: &HeaderMap) -> &'static str {
    let accept = headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join(",");
    if accept.contains("application/json")
        && !accept.contains("application/vnd.spring-boot.actuator")
    {
        "application/json"
    } else {
        ACTUATOR_JSON
    }
}
