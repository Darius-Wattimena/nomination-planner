//! Only for the developers: moving ranked beatmaps between planners, and importing the ranked history of osu!. The Kotlin
//! backend's `DeveloperController`.
//!
//! The routes carry their own state, so [`router`] is merged as it is next to the other routes, inside the login layer:
//! `.merge(developer::router(DeveloperTools::new(&services, &db, &config.osu).await?))`.

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;

use axum::body::{Body, HttpBody};
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mongodb::Database;
use serde::Deserialize;

use crate::auth::extract::problem;
use crate::auth::{Authorized, Developer};
use crate::config;
use crate::model::Time;
use crate::osu::Clock;
use crate::service::history_import::{HistoryImportService, HistorySettings, HistoryStatus};
use crate::service::transfer::{ImportError, ImportStatus, TempFile, TransferService};
use crate::service::{self, Services};
use crate::store::HistoryImportStore;

/// The largest file the import takes. An export of the whole ranked history is tens of megabytes gzipped.
pub const MAX_IMPORT_BYTES: usize = 50 * 1024 * 1024;

/// What the developer routes need
#[derive(Clone)]
pub struct DeveloperTools {
    pub transfer: Arc<TransferService>,
    pub history: Arc<HistoryImportService>,
}

impl DeveloperTools {
    /// Both services on the shared stores of `services`, the ranked history import keeping to `osu.history-import`
    pub async fn new(
        services: &Services,
        database: &Database,
        osu: &config::Osu,
    ) -> service::Result<Self> {
        let history = HistoryImportService::new(
            services,
            HistoryImportStore::new(database).await?,
            HistorySettings::from_config(osu),
            services.clock.clone(),
        )
        .await?;
        Ok(DeveloperTools {
            transfer: Arc::new(TransferService::new(
                services.beatmaps.clone(),
                services.events.clone(),
                services.users.clone(),
                services.user_service.clone(),
                services.role_history.clone(),
                services.clock.clone(),
            )),
            history: Arc::new(history),
        })
    }
}

pub fn router(tools: DeveloperTools) -> Router {
    Router::new()
        .route("/v2/developer/export", get(export))
        .route("/v2/developer/import", get(find_import_status).post(import))
        .route("/v2/developer/history", get(find_history_status))
        .route("/v2/developer/history/start", post(start_history))
        .route("/v2/developer/history/modes", post(guess_modes))
        .route(
            "/v2/developer/history/corrections",
            post(correct_nominators),
        )
        .route("/v2/developer/history/stop", post(stop_history))
        .with_state(tools)
}

/// `ImportException` of the Kotlin backend: 400 with only the `detail`, as plain JSON
impl IntoResponse for ImportError {
    fn into_response(self) -> Response {
        #[derive(serde::Serialize)]
        struct Refused {
            detail: String,
        }
        (StatusCode::BAD_REQUEST, Json(Refused { detail: self.0 })).into_response()
    }
}

/// What went wrong on the side of the planner or osu!: 500, logged
fn failed(error: impl std::fmt::Display) -> Response {
    tracing::error!("The developer tools failed: {error}");
    problem(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong")
}

/// Every ranked beatmap with its history, the users it mentions and the role history, as a gzipped JSON file
async fn export(_: Authorized<Developer>, State(tools): State<DeveloperTools>) -> Response {
    let bytes = match tools.transfer.export().await {
        Ok(bytes) => bytes,
        Err(error) => return failed(error),
    };
    let today = Time::from_millis(crate::osu::SystemClock.now_millis()).date();
    let disposition = format!("attachment; filename=\"planner-ranked-{today}.json.gz\"");
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gzip"),
    );
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportQuery {
    dry_run: Option<bool>,
}

/// Kept on disk instead of in memory, an export of the whole ranked history is tens of megabytes. `Err` is the answer.
async fn save(mut body: Body) -> Result<TempFile, Box<Response>> {
    let refuse = |error: std::io::Error| Box::new(failed(error));
    let mut file = TempFile::new().map_err(refuse)?;
    let mut size = 0;
    while let Some(frame) = poll_fn(|context| Pin::new(&mut body).poll_frame(context)).await {
        let frame = frame.map_err(|error| Box::new(failed(error)))?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        size += data.len();
        if size > MAX_IMPORT_BYTES {
            return Err(Box::new(problem(
                StatusCode::PAYLOAD_TOO_LARGE,
                "The file is larger than 50 MB",
            )));
        }
        file.write_all(&data).map_err(refuse)?;
    }
    file.close().map_err(refuse)?;
    Ok(file)
}

/// What importing the file would do, or with `dryRun=false` starts it. Only ever adds ranked beatmaps that are new.
async fn import(
    _: Authorized<Developer>,
    State(tools): State<DeveloperTools>,
    Query(query): Query<ImportQuery>,
    body: Body,
) -> Response {
    let file = match save(body).await {
        Ok(file) => file,
        Err(answer) => return *answer,
    };
    let summary = if query.dry_run == Some(false) {
        // Deleted once the import is done
        tools.transfer.start(file).await
    } else {
        tools.transfer.check(file.path()).await
    };
    match summary {
        Ok(summary) => Json(summary).into_response(),
        Err(refused) => refused.into_response(),
    }
}

async fn find_import_status(
    _: Authorized<Developer>,
    State(tools): State<DeveloperTools>,
) -> Json<ImportStatus> {
    Json(tools.transfer.find_status())
}

async fn find_history_status(
    _: Authorized<Developer>,
    State(tools): State<DeveloperTools>,
) -> Json<HistoryStatus> {
    Json(tools.history.find_status())
}

/// Starts or continues importing every ranked beatmap of osu!, which takes hours
async fn start_history(_: Authorized<Developer>, State(tools): State<DeveloperTools>) -> Response {
    running(&tools, tools.history.start())
}

/// Works out again who nominated which gamemode of the old ranked beatmaps
async fn guess_modes(_: Authorized<Developer>, State(tools): State<DeveloperTools>) -> Response {
    running(&tools, tools.history.start_modes())
}

/// Puts right who nominated which gamemode of the ranked beatmaps with several gamemodes, as osu! kept it
async fn correct_nominators(
    _: Authorized<Developer>,
    State(tools): State<DeveloperTools>,
) -> Response {
    running(&tools, tools.history.start_corrections())
}

async fn stop_history(
    _: Authorized<Developer>,
    State(tools): State<DeveloperTools>,
) -> Json<HistoryStatus> {
    tools.history.stop();
    Json(tools.history.find_status())
}

/// 409 when something was running already
fn running(tools: &DeveloperTools, started: bool) -> Response {
    if !started {
        return problem(
            StatusCode::CONFLICT,
            "The import of the ranked history is already running",
        );
    }
    Json(tools.history.find_status()).into_response()
}
