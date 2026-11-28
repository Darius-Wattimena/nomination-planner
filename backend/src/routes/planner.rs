//! `/v2/planner`: the planner feed and its long-poll, the ranked feed and the former nominators, like the Kotlin
//! `PlannerController`.

use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::http::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, ETAG, IF_NONE_MATCH, VARY,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};

use super::error::ApiError;
use super::params::Params;
use crate::auth::{Authorized, Viewer};
use crate::model::Gamemode;
use crate::service::ranked::RankedAnswer;
use crate::service::reading::Reading;

pub fn router(reading: Arc<Reading>) -> Router {
    Router::new()
        .route("/v2/planner", get(find))
        .route("/v2/planner/wait", get(wait))
        .route("/v2/planner/former", get(former))
        .route("/v2/planner/ranked", get(ranked))
        .with_state(reading)
}

async fn find(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    RawQuery(query): RawQuery,
) -> Response {
    let since = Params::parse(query.as_deref()).text("since");
    Json(reading.planner.find(since.as_deref())).into_response()
}

/// Like the planner, only answers once something changed since then, or after a while
async fn wait(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    RawQuery(query): RawQuery,
) -> Response {
    let since = Params::parse(query.as_deref()).text("since");
    let update = reading.live.wait(since.as_deref()).await;
    Json(&*update).into_response()
}

/// Everyone who nominated before in a gamemode they have no role in now, only asked for when someone looks for them
async fn former(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let gamemode: Option<Gamemode> = Params::parse(query.as_deref()).optional("gamemode")?;
    Ok(Json(reading.beatmap_reads.find_former_nominators(gamemode)).into_response())
}

/// Everything is sent as it is kept, gzipped, to a browser that takes gzip, with an `ETag` so a browser that has it already
/// gets `304`
async fn ranked(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let since = Params::parse(query.as_deref()).text("since");
    let ranked = reading.ranked.clone();
    // Putting everything together takes a while with the whole history, so not on a thread that answers requests
    let answer = tokio::task::spawn_blocking(move || ranked.find(since.as_deref()))
        .await
        .map_err(|error| {
            ApiError::Internal(format!("Putting the ranked feed together failed: {error}"))
        })?;
    let snapshot = match answer {
        RankedAnswer::Update(update) => return Ok(Json(update).into_response()),
        RankedAnswer::Full(snapshot) => snapshot,
    };

    let etag = HeaderValue::from_str(snapshot.etag()).expect("hex in quotes");
    let mut response = if matches_etag(&headers, snapshot.etag()) {
        StatusCode::NOT_MODIFIED.into_response()
    } else if takes_gzip(&headers) {
        let mut response = snapshot.gzipped().to_vec().into_response();
        response
            .headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        response
    } else {
        snapshot.json().into_response()
    };
    let response_headers = response.headers_mut();
    response_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response_headers.insert(ETAG, etag);
    response_headers.insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    // Asks every time, the ETag tells whether the browser has it already
    response_headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    Ok(response)
}

fn header_parts<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Vec<&'a str> {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .collect()
}

/// `Accept-Encoding` has gzip (or anything) without `q=0`
fn takes_gzip(headers: &HeaderMap) -> bool {
    header_parts(headers, &ACCEPT_ENCODING)
        .into_iter()
        .any(|coding| {
            let mut parts = coding.split(';').map(str::trim);
            let name = parts.next().unwrap_or_default();
            let refused = parts.any(|part| {
                part.strip_prefix("q=")
                    .and_then(|q| q.parse::<f32>().ok())
                    .is_some_and(|q| q == 0.0)
            });
            (name.eq_ignore_ascii_case("gzip") || name == "*") && !refused
        })
}

fn matches_etag(headers: &HeaderMap, etag: &str) -> bool {
    header_parts(headers, &IF_NONE_MATCH)
        .into_iter()
        .any(|tag| tag == "*" || tag.trim_start_matches("W/") == etag)
}
