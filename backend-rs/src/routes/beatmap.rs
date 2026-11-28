//! `/v2/beatmap`: reading beatmaps, like the reading half of the Kotlin `BeatmapController`.
//!
//! TODO(phase 4): adding, syncing, nominators, status, note and deleting.

use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};

use super::error::ApiError;
use super::params::Params;
use crate::auth::{Authorized, Viewer};
use crate::model::{Id, PageLimit};
use crate::service::reading::Reading;

pub fn router(reading: Arc<Reading>) -> Router {
    Router::new()
        .route("/v2/beatmap/count", get(count))
        .route("/v2/beatmap/find/table", get(table))
        .route("/v2/beatmap/{id}", get(find))
        .route("/v2/beatmap/{id}/events", get(events))
        .with_state(reading)
}

pub fn not_on_planner(id: &str) -> ApiError {
    ApiError::NotFound(format!("Beatmap {id} is not on the planner"))
}

async fn find(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let beatmap = reading
        .beatmap_reads
        .find_exposed_beatmap(&Id::from(id.as_str()))
        .ok_or_else(|| not_on_planner(&id))?;
    Ok(Json(beatmap).into_response())
}

/// The newest of what happened to it, empty for what happened before the history was kept
async fn events(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let events = reading
        .beatmap_reads
        .find_events(&Id::from(id.as_str()))
        .await?;
    Ok(Json(events).into_response())
}

async fn count(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let filter = Params::parse(query.as_deref()).beatmap_filter()?;
    Ok(Json(reading.beatmap_reads.count_beatmaps(&filter)).into_response())
}

async fn table(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref());
    // In the order Spring binds them, the first that is wrong answers
    let filter = params.beatmap_filter()?;
    let page_number: i32 = params.required("pageNumber")?;
    let page_limit: PageLimit = params.required("pageLimit")?;
    let page = reading
        .beatmap_reads
        .find_beatmaps(&filter, i64::from(page_number), page_limit);
    Ok(Json(page).into_response())
}
