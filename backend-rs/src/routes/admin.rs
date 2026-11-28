//! Syncing with osu! on request and the preview of the weekly summary, for admins. The Kotlin backend's `AdminController`,
//! nested under `/v2/admin`.
//!
//! The parameters are read as Spring reads them, so a wrong one gets the same 400 answer: booleans as `true`/`false`,
//! `on`/`off`, `yes`/`no` or `1`/`0`, lists split on commas, and an empty value as no value.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;
use serde_json::Value;

use crate::auth::extract::problem;
use crate::auth::{Admin, Authorized};
use crate::model::{BeatmapPage, BeatmapStatus, Id};
use crate::osu::OsuError;
use crate::service::sync::MAX_DAYS;
use crate::service::weekly_summary::WeeklySummaryService;
use crate::service::{ServiceError, Services, SyncService};

/// How many days `/sync/beatmaps/missing` looks back without `days`
pub const DEFAULT_IMPORT_DAYS: i32 = 30;

/// What the admin routes need
#[derive(Clone)]
pub struct AdminState {
    pub sync: Arc<SyncService>,
    pub weekly_summary: Arc<WeeklySummaryService>,
}

impl AdminState {
    pub fn new(services: &Services, weekly_summary: Arc<WeeklySummaryService>) -> Self {
        AdminState {
            sync: services.sync_service.clone(),
            weekly_summary,
        }
    }
}

/// The routes, to nest under `/v2/admin`
pub fn router(state: AdminState) -> Router {
    Router::new()
        .route("/weekly-summary/preview", post(preview_weekly_summary))
        .route("/sync/users/ids", post(sync_users))
        .route("/sync/beatmaps/pending", post(sync_pending_beatmaps))
        .route("/sync/users/groups", post(sync_group_members))
        .route("/sync/beatmaps/missing", post(import_missing_beatmaps))
        .route("/sync/waiting", get(find_waiting))
        .with_state(state)
}

/// How many were queued to sync
#[derive(Serialize)]
pub struct Queued {
    pub queued: usize,
}

/// Whether the search started, `false` when the same search is still going
#[derive(Serialize)]
pub struct Searching {
    pub started: bool,
}

type Params = Query<Vec<(String, String)>>;

/// What the weekly summary would post right now, with the gamemode each part goes to
async fn preview_weekly_summary(
    _: Authorized<Admin>,
    State(state): State<AdminState>,
) -> Result<Response, AdminError> {
    let preview = state.weekly_summary.preview().await?;
    Ok((
        [(header::CONTENT_TYPE, "text/plain;charset=UTF-8")],
        preview,
    )
        .into_response())
}

/// Queues the users to sync, only the unknown and restricted ones unless forced
async fn sync_users(
    _: Authorized<Admin>,
    State(state): State<AdminState>,
    Query(params): Params,
    body: Bytes,
) -> Result<Json<Queued>, AdminError> {
    let force = boolean(&params, "force")?.unwrap_or(false);
    let users =
        ids(&body).ok_or_else(|| AdminError::BadRequest("Failed to read request".into()))?;
    Ok(Json(Queued {
        queued: state.sync.sync_users(&users, force),
    }))
}

/// Queues the beatmaps in progress with one of these statuses to sync, all of them without a status
async fn sync_pending_beatmaps(
    _: Authorized<Admin>,
    State(state): State<AdminState>,
    Query(params): Params,
) -> Result<Json<Queued>, AdminError> {
    let statuses = statuses(&params)?;
    let not_pending: Vec<&str> = statuses
        .iter()
        .filter(|status| !BeatmapPage::Pending.shows(**status))
        .map(|status| status.as_str())
        .collect();
    if !not_pending.is_empty() {
        return Err(AdminError::BadRequest(format!(
            "Not a status of a beatmap in progress: {}",
            not_pending.join(", ")
        )));
    }
    Ok(Json(Queued {
        queued: state.sync.sync_pending_beatmaps(&statuses),
    }))
}

/// Queues everyone in the BN, probationary BN and NAT on osu! to sync, and everyone the planner has in them who may have
/// left
async fn sync_group_members(
    _: Authorized<Admin>,
    State(state): State<AdminState>,
) -> Result<Json<Queued>, AdminError> {
    Ok(Json(Queued {
        queued: state.sync.sync_group_members().await?,
    }))
}

/// Imports the beatmaps nominated on osu! in the last days that are not on the planner, in the background
async fn import_missing_beatmaps(
    _: Authorized<Admin>,
    State(state): State<AdminState>,
    Query(params): Params,
) -> Result<Json<Searching>, AdminError> {
    let days = integer(&params, "days")?.unwrap_or(DEFAULT_IMPORT_DAYS);
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(AdminError::BadRequest(format!(
            "The days to look back are from 1 to {MAX_DAYS}"
        )));
    }
    Ok(Json(Searching {
        started: state.sync.import_missing_beatmaps(days),
    }))
}

/// How many beatmaps and users are still waiting to be synced in the background
async fn find_waiting(_: Authorized<Admin>, State(state): State<AdminState>) -> Json<usize> {
    Json(state.sync.find_waiting())
}

// Reading parameters and the body like Spring

/// The values of a parameter, every time it is given
fn values<'a>(params: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    params
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

fn not_converted(name: &str, value: &str) -> AdminError {
    AdminError::BadRequest(format!("Failed to convert '{name}' with value: '{value}'"))
}

/// The first value of a parameter, `None` when missing or empty
fn single<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    values(params, name)
        .first()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
}

fn boolean(params: &[(String, String)], name: &str) -> Result<Option<bool>, AdminError> {
    let Some(value) = single(params, name) else {
        return Ok(None);
    };
    match value.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(Some(true)),
        "false" | "off" | "no" | "0" => Ok(Some(false)),
        _ => Err(not_converted(name, value)),
    }
}

fn integer(params: &[(String, String)], name: &str) -> Result<Option<i32>, AdminError> {
    single(params, name)
        .map(|value| value.parse().map_err(|_| not_converted(name, value)))
        .transpose()
}

/// `status=Qualified,Reset`, also given more than once, in the order given and each once
fn statuses(params: &[(String, String)]) -> Result<Vec<BeatmapStatus>, AdminError> {
    let given = values(params, "status");
    let mut statuses = Vec::new();
    for value in &given {
        for name in value
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            let status: BeatmapStatus = name
                .parse()
                .map_err(|_| not_converted("status", &given.join(",")))?;
            if !statuses.contains(&status) {
                statuses.push(status);
            }
        }
    }
    Ok(statuses)
}

/// A JSON list of ids, as Jackson reads a `Set<String>`: numbers are taken as text, each id once. `None` for a missing or
/// unreadable body.
fn ids(body: &[u8]) -> Option<Vec<Id>> {
    let Value::Array(values) = serde_json::from_slice(body).ok()? else {
        return None;
    };
    let mut ids: Vec<Id> = Vec::with_capacity(values.len());
    for value in values {
        let id = match value {
            Value::String(text) => Id::from(text.as_str()),
            Value::Number(number) => Id::from(number.to_string().as_str()),
            Value::Bool(flag) => Id::from(flag.to_string().as_str()),
            _ => return None,
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Some(ids)
}

// Answers when something goes wrong, like DefaultExceptionHandler

#[derive(Debug)]
pub enum AdminError {
    BadRequest(String),
    Service(ServiceError),
}

impl From<ServiceError> for AdminError {
    fn from(error: ServiceError) -> Self {
        AdminError::Service(error)
    }
}

impl IntoResponse for AdminError {
    fn into_response(self) -> Response {
        match self {
            AdminError::BadRequest(detail) => problem(StatusCode::BAD_REQUEST, &detail),
            AdminError::Service(ServiceError::Osu(OsuError::LoginExpired)) => {
                problem(StatusCode::UNAUTHORIZED, "Please log in again")
            }
            AdminError::Service(error @ (ServiceError::Osu(_) | ServiceError::NoToken)) => {
                tracing::warn!("osu! is unavailable: {error}");
                problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "osu! can't be reached right now. Try again in a moment.",
                )
            }
            AdminError::Service(error) => {
                // TODO(phase 4): also to the developer on Discord, as DefaultExceptionHandler does
                tracing::error!("Unhandled exception occurred: {error}");
                problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong on the planner. Try again later.",
                )
            }
        }
    }
}
