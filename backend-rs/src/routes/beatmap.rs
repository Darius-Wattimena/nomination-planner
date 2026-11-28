//! `/v2/beatmap`: reading and changing beatmaps, like the Kotlin `BeatmapController`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{FromRef, Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};

use super::body;
use super::error::ApiError;
use super::params::Params;
use crate::auth::{Admin, Authorized, Editor, Login, Viewer};
use crate::model::{Beatmap, BeatmapStatus, Gamemode, Id, NewBeatmap, PageLimit};
use crate::osu::OsuError;
use crate::service::beatmap_changes::{AddResult, NominatorChange};
use crate::service::reading::Reading;
use crate::service::{BeatmapChanges, ServiceError, Services, UserService};

/// The longest note, in characters as Kotlin counts them (UTF-16)
pub const MAX_NOTE_LENGTH: usize = 2000;

/// What the beatmap routes reach
#[derive(Clone)]
pub struct BeatmapState {
    pub reading: Arc<Reading>,
    pub changes: Arc<BeatmapChanges>,
    pub users: Arc<UserService>,
}

impl FromRef<BeatmapState> for Arc<Reading> {
    fn from_ref(state: &BeatmapState) -> Self {
        state.reading.clone()
    }
}

pub fn router(reading: Arc<Reading>, services: &Services) -> Router {
    let state = BeatmapState {
        reading,
        changes: services.beatmap_changes.clone(),
        users: services.user_service.clone(),
    };
    Router::new()
        .route("/v2/beatmap/count", get(count))
        .route("/v2/beatmap/find/table", get(table))
        .route("/v2/beatmap/add", post(add))
        .route("/v2/beatmap/{id}", get(find).delete(delete))
        .route("/v2/beatmap/{id}/events", get(events))
        .route("/v2/beatmap/{id}/sync", post(sync))
        .route("/v2/beatmap/{id}/{mode}/nominator", patch(nominator))
        .route("/v2/beatmap/{id}/status", patch(status))
        .route("/v2/beatmap/{id}/note", patch(note))
        .with_state(state)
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

fn bad_request(detail: &str) -> ApiError {
    ApiError::BadRequest(detail.to_owned())
}

/// What went wrong while changing something. When osu! no longer accepts their login, they have to log in again.
async fn failed(login: &Login, error: ServiceError) -> ApiError {
    if matches!(error, ServiceError::Osu(OsuError::LoginExpired)) {
        login.end_session().await;
    }
    error.into()
}

fn exposed(state: &BeatmapState, beatmap: &Beatmap) -> Response {
    Json(state.reading.beatmap_reads.to_exposed_beatmap(beatmap)).into_response()
}

async fn add(
    login: Authorized<Editor>,
    State(state): State<BeatmapState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let new_beatmap: NewBeatmap = body::json(&headers, &body)?;
    let id = new_beatmap.osu_id.to_string();
    if id.is_empty() || !id.bytes().all(|it| it.is_ascii_digit()) {
        return Err(bad_request("The id of a beatmap only has digits"));
    }
    if new_beatmap.gamemodes.is_empty() {
        return Err(bad_request("A beatmap needs at least one game mode"));
    }

    let already_on_planner =
        || ApiError::Conflict(format!("Beatmap {id} is already on the planner"));
    // Their osu! token is only needed for a beatmap that isn't on the planner yet
    if state.changes.find_beatmap(&new_beatmap.osu_id).is_some() {
        return Err(already_on_planner());
    }
    let token = login.access_token().await?;
    let result = match state
        .changes
        .add_beatmap(&token, login.osu_id(), &new_beatmap)
        .await
    {
        Ok(result) => result,
        Err(error) => return Err(failed(&login, error).await),
    };
    match result {
        AddResult::Added(beatmap) => Ok(exposed(&state, &beatmap)),
        AddResult::AlreadyOnPlanner => Err(already_on_planner()),
        AddResult::UnknownToOsu => Err(ApiError::NotFound(format!(
            "osu! doesn't know beatmap {id}"
        ))),
    }
}

/// Syncs a beatmap with osu! right away
async fn sync(
    login: Authorized<Editor>,
    State(state): State<BeatmapState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let osu_id = Id::from(id.as_str());
    // Their osu! token is only needed for a beatmap on the planner
    if state.changes.find_beatmap(&osu_id).is_none() {
        return Err(not_on_planner(&id));
    }
    let token = login.access_token().await?;
    let synced = match state
        .changes
        .sync_beatmap(&token, &osu_id, login.osu_id())
        .await
    {
        Ok(synced) => synced,
        Err(error) => return Err(failed(&login, error).await),
    };
    let beatmap = synced.ok_or_else(|| not_on_planner(&id))?;
    Ok(exposed(&state, &beatmap))
}

async fn nominator(
    login: Authorized<Editor>,
    State(state): State<BeatmapState>,
    Path((id, mode)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    // In the order Spring binds them, the first that is wrong answers
    let params = Params::parse(query.as_deref());
    let missing =
        |name: &str| ApiError::BadRequest(format!("Required parameter '{name}' is not present."));
    let old = params.text("old").ok_or_else(|| missing("old"))?;
    let new = params.text("new").ok_or_else(|| missing("new"))?;
    let gamemode: Gamemode = mode.parse().map_err(|_| {
        ApiError::BadRequest(format!("Failed to convert 'mode' with value: '{mode}'"))
    })?;
    let (old, new) = (Id::from(old), Id::from(new));

    // The planner also knows the missing nominator
    if state.users.find_user_by_id(&new).is_none() {
        return Err(ApiError::BadRequest(format!(
            "User {new} is unknown to the planner"
        )));
    }

    let change = state
        .changes
        .update_beatmap_nominator(login.osu_id(), &Id::from(id.as_str()), gamemode, &old, &new)
        .await?;
    match change {
        NominatorChange::Changed(beatmap) | NominatorChange::Unchanged(beatmap) => {
            Ok(exposed(&state, &beatmap))
        }
        NominatorChange::Conflict => Err(ApiError::Conflict(
            "Someone else changed the nominators first".to_owned(),
        )),
        NominatorChange::NotOnPlanner => Err(not_on_planner(&id)),
    }
}

async fn status(
    login: Authorized<Admin>,
    State(state): State<BeatmapState>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let new: BeatmapStatus = Params::parse(query.as_deref()).required("new")?;
    let found = state
        .changes
        .update_beatmap_status(login.osu_id(), &Id::from(id.as_str()), new)
        .await?;
    if !found {
        return Err(not_on_planner(&id));
    }
    Ok(StatusCode::OK.into_response())
}

async fn note(
    login: Authorized<Editor>,
    State(state): State<BeatmapState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    // There is no body when clearing the note
    let note = body::plain_text(&headers, &body)?;
    if note.encode_utf16().count() > MAX_NOTE_LENGTH {
        return Err(ApiError::BadRequest(format!(
            "A note has at most {MAX_NOTE_LENGTH} characters"
        )));
    }
    let found = state
        .changes
        .update_beatmap_note(login.osu_id(), &Id::from(id.as_str()), &note)
        .await?;
    if !found {
        return Err(not_on_planner(&id));
    }
    Ok(StatusCode::OK.into_response())
}

async fn delete(
    login: Authorized<Admin>,
    State(state): State<BeatmapState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let deleted = state
        .changes
        .delete_beatmap(login.osu_id(), &Id::from(id.as_str()))
        .await?;
    if !deleted {
        return Err(not_on_planner(&id));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
