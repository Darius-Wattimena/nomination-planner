//! Only for the developers: moving ranked beatmaps between planners, and importing the ranked history of osu!. The Kotlin
//! backend's `DeveloperController`.
//!
//! The routes carry their own state, so [`router`] is merged as it is next to the other routes, inside the login layer:
//! `.merge(developer::router(DeveloperTools::new(&services, &db, &config.osu).await?))`.

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;

use axum::body::{Body, HttpBody};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use mongodb::Database;
use serde::{Deserialize, Serialize};

use crate::auth::extract::problem;
use crate::auth::{Admin, Authorized, Developer};
use crate::config;
use crate::model::{Beatmap, Gamemode, Id, Time};
use crate::osu::Clock;
use crate::service::history_import::{
    ConfirmedModes, HistoryImportService, HistorySettings, HistoryStatus, Refused, ResolvedBeatmap,
};
use crate::service::transfer::{ImportError, ImportStatus, TempFile, TransferService};
use crate::service::users::{RESTRICTED_NAME, UserService};
use crate::service::{self, Services};
use crate::store::HistoryImportStore;

/// The largest file the import takes. An export of the whole ranked history is tens of megabytes gzipped.
pub const MAX_IMPORT_BYTES: usize = 50 * 1024 * 1024;

/// What the developer routes need
#[derive(Clone)]
pub struct DeveloperTools {
    pub transfer: Arc<TransferService>,
    pub history: Arc<HistoryImportService>,
    pub users: Arc<UserService>,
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
            users: services.user_service.clone(),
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
        .route(
            "/v2/developer/history/missing-modes",
            post(add_missing_modes),
        )
        .route("/v2/admin/review", get(find_unsure))
        .route("/v2/admin/review/{id}", post(resolve))
        .route("/v2/admin/review/fill", post(fill_in))
        .route("/v2/admin/review/nominators", get(find_nominator_modes))
        .route("/v2/admin/review/nominators/{id}", post(confirm_modes))
        .route("/v2/admin/restricted", get(find_restricted))
        .route("/v2/admin/restricted/{id}", patch(name_restricted))
        .route(
            "/v2/admin/corrections",
            get(export_corrections).post(import_corrections),
        )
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

/// Asks osu! what gamemodes the old ranked beatmaps of the planner have, adding the missing ones for the NAT to tell who
/// nominated them
async fn add_missing_modes(
    _: Authorized<Developer>,
    State(tools): State<DeveloperTools>,
) -> Response {
    running(&tools, tools.history.start_missing_modes())
}

/// Someone on a beatmap the NAT looks at
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Person {
    osu_id: Id,
    username: String,
    restricted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnsureMode {
    gamemode: Gamemode,
    nominators: Vec<Id>,
    guessed: bool,
}

/// A ranked beatmap of which it isn't sure who nominated which gamemode
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Unsure {
    osu_id: Id,
    artist: String,
    title: String,
    mapper: String,
    date_ranked: Option<Time>,
    gamemodes: Vec<UnsureMode>,
    /// Everyone who nominated it, to choose from
    nominators: Vec<Person>,
}

fn person(tools: &DeveloperTools, osu_id: &Id) -> Person {
    let user = tools.users.find_user_by_id(osu_id);
    Person {
        osu_id: osu_id.clone(),
        username: user
            .as_ref()
            .map_or_else(|| osu_id.to_string(), |it| it.username.to_string()),
        restricted: user.is_some_and(|it| it.restricted == Some(true)),
    }
}

fn unsure(tools: &DeveloperTools, beatmap: &Beatmap) -> Unsure {
    let mut nominators: Vec<Id> = Vec::new();
    for nominator in beatmap.gamemodes.iter().flat_map(|it| it.nominators.iter()) {
        if !nominator.nominator_id.is_missing() && !nominators.contains(&nominator.nominator_id) {
            nominators.push(nominator.nominator_id.clone());
        }
    }
    Unsure {
        osu_id: beatmap.osu_id.clone(),
        artist: beatmap.artist.to_string(),
        title: beatmap.title.to_string(),
        mapper: beatmap.mapper.to_string(),
        date_ranked: beatmap.date_ranked,
        gamemodes: beatmap
            .gamemodes
            .iter()
            .map(|mode| UnsureMode {
                gamemode: mode.gamemode,
                nominators: mode
                    .nominators
                    .iter()
                    .map(|it| it.nominator_id.clone())
                    .filter(|it| !it.is_missing())
                    .collect(),
                guessed: mode.guessed,
            })
            .collect(),
        nominators: nominators.iter().map(|it| person(tools, it)).collect(),
    }
}

/// The ranked beatmaps of which it isn't sure who nominated which gamemode, the last ranked first
async fn find_unsure(
    _: Authorized<Admin>,
    State(tools): State<DeveloperTools>,
) -> Json<Vec<Unsure>> {
    Json(
        tools
            .history
            .find_unsure()
            .iter()
            .map(|it| unsure(&tools, it))
            .collect(),
    )
}

#[derive(Deserialize)]
struct ResolvedMode {
    gamemode: Gamemode,
    nominators: Vec<Id>,
}

#[derive(Deserialize)]
struct Resolved {
    gamemodes: Vec<ResolvedMode>,
}

/// Who nominated which gamemode of an unsure beatmap, as the NAT tells it
async fn resolve(
    _: Authorized<Admin>,
    State(tools): State<DeveloperTools>,
    Path(id): Path<String>,
    Json(body): Json<Resolved>,
) -> Response {
    let wanted: Vec<(Gamemode, Vec<Id>)> = body
        .gamemodes
        .into_iter()
        .map(|it| (it.gamemode, it.nominators))
        .collect();
    match tools.history.resolve(&Id::from(id.as_str()), &wanted).await {
        Ok(Ok(beatmap)) => Json(unsure(&tools, &beatmap)).into_response(),
        Ok(Err(Refused::NotUnsure)) => problem(
            StatusCode::NOT_FOUND,
            "This beatmap isn't one of which it is unsure who nominated what",
        ),
        Ok(Err(Refused::Invalid(reason))) => problem(StatusCode::BAD_REQUEST, &reason),
        Err(error) => failed(error),
    }
}

/// A beatmap a restricted user nominated or mapped, to have a look at
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TheirBeatmap {
    osu_id: Id,
    artist: String,
    title: String,
    status: crate::model::BeatmapStatus,
    mapped: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RestrictedPerson {
    #[serde(flatten)]
    person: Person,
    beatmaps: Vec<TheirBeatmap>,
}

/// Everyone osu! doesn't show with the beatmaps they nominated or mapped, the ones without a known name first
async fn find_restricted(
    _: Authorized<Admin>,
    State(tools): State<DeveloperTools>,
) -> Json<Vec<RestrictedPerson>> {
    Json(
        tools
            .users
            .find_restricted()
            .iter()
            .map(|user| RestrictedPerson {
                person: person(&tools, &user.osu_id),
                beatmaps: tools
                    .history
                    .beatmaps_of(&user.osu_id)
                    .iter()
                    .map(|it| TheirBeatmap {
                        osu_id: it.osu_id.clone(),
                        artist: it.artist.to_string(),
                        title: it.title.to_string(),
                        status: it.status,
                        mapped: it.mapper_id == user.osu_id,
                    })
                    .collect(),
            })
            .collect(),
    )
}

/// Fills in the nominators of unsure beatmaps from the groups they were in and their beatmaps with one gamemode
async fn fill_in(_: Authorized<Admin>, State(tools): State<DeveloperTools>) -> Response {
    match tools.history.fill_in_unsure().await {
        Ok(filled) => Json(filled).into_response(),
        Err(error) => failed(error),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SingleCount {
    gamemode: Gamemode,
    count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NominatorModes {
    #[serde(flatten)]
    person: Person,
    beatmaps: usize,
    gamemodes: Vec<Gamemode>,
    single: Vec<SingleCount>,
    confirmed: bool,
}

/// The nominators of unsure beatmaps whose gamemodes are worth a look
async fn find_nominator_modes(
    _: Authorized<Admin>,
    State(tools): State<DeveloperTools>,
) -> Response {
    match tools.history.find_nominator_modes().await {
        Ok(list) => Json(
            list.iter()
                .map(|it| NominatorModes {
                    person: person(&tools, &it.user_id),
                    beatmaps: it.beatmaps,
                    gamemodes: it.gamemodes.clone(),
                    single: it
                        .single
                        .iter()
                        .map(|(gamemode, count)| SingleCount {
                            gamemode: *gamemode,
                            count: *count,
                        })
                        .collect(),
                    confirmed: it.confirmed,
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(error) => failed(error),
    }
}

#[derive(Deserialize)]
struct Confirmed {
    gamemodes: Vec<Gamemode>,
}

/// The gamemodes someone nominated, as the NAT confirms it
async fn confirm_modes(
    _: Authorized<Admin>,
    State(tools): State<DeveloperTools>,
    Path(id): Path<String>,
    Json(body): Json<Confirmed>,
) -> Response {
    if body.gamemodes.is_empty() {
        return problem(StatusCode::BAD_REQUEST, "Pick at least one gamemode");
    }
    let result = tools
        .history
        .confirm_modes(&Id::from(id.as_str()), &body.gamemodes)
        .await;
    match result {
        Ok(filled) => Json(filled).into_response(),
        Err(error) => failed(error),
    }
}

#[derive(Deserialize)]
struct Naming {
    username: String,
}

fn valid_name(username: &str) -> bool {
    !username.is_empty() && username.chars().count() <= 32
}

/// The name the NAT gave a restricted user
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NamedUser {
    user_id: Id,
    username: String,
}

/// Everything the NAT corrected by hand, to carry over to another planner
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Corrections {
    #[serde(default)]
    confirmed: Vec<ConfirmedModes>,
    #[serde(default)]
    beatmaps: Vec<ResolvedBeatmap>,
    #[serde(default)]
    restricted: Vec<NamedUser>,
}

/// The corrections of this planner as a JSON file
async fn export_corrections(_: Authorized<Admin>, State(tools): State<DeveloperTools>) -> Response {
    let (confirmed, beatmaps) = match tools.history.export_corrections().await {
        Ok(found) => found,
        Err(error) => return failed(error),
    };
    let restricted = tools
        .users
        .find_restricted()
        .iter()
        .filter(|it| &*it.username != RESTRICTED_NAME)
        .map(|it| NamedUser {
            user_id: it.osu_id.clone(),
            username: it.username.to_string(),
        })
        .collect();
    let today = Time::from_millis(crate::osu::SystemClock.now_millis()).date();
    let disposition = format!("attachment; filename=\"planner-corrections-{today}.json\"");
    let mut response = Json(Corrections {
        confirmed,
        beatmaps,
        restricted,
    })
    .into_response();
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// Applies the corrections of another planner, leaving out what doesn't fit this one
async fn import_corrections(
    _: Authorized<Admin>,
    State(tools): State<DeveloperTools>,
    Json(body): Json<Corrections>,
) -> Response {
    let mut named = 0;
    let mut named_skipped = 0;
    for it in &body.restricted {
        let username = it.username.trim();
        if !valid_name(username) || username == RESTRICTED_NAME {
            named_skipped += 1;
            continue;
        }
        match tools.users.name_restricted(&it.user_id, username).await {
            Ok(Some(_)) => named += 1,
            Ok(None) => named_skipped += 1,
            Err(error) => return failed(error),
        }
    }
    match tools
        .history
        .import_corrections(&body.confirmed, &body.beatmaps)
        .await
    {
        Ok(mut applied) => {
            applied.named = named;
            applied.named_skipped = named_skipped;
            Json(applied).into_response()
        }
        Err(error) => failed(error),
    }
}

/// Gives a restricted user the name they had
async fn name_restricted(
    _: Authorized<Admin>,
    State(tools): State<DeveloperTools>,
    Path(id): Path<String>,
    Json(body): Json<Naming>,
) -> Response {
    let username = body.username.trim();
    if !valid_name(username) {
        return problem(StatusCode::BAD_REQUEST, "Give a name of 1 to 32 characters");
    }
    let osu_id = Id::from(id.as_str());
    match tools.users.name_restricted(&osu_id, username).await {
        Ok(Some(_)) => Json(person(&tools, &osu_id)).into_response(),
        Ok(None) => problem(StatusCode::NOT_FOUND, "This user isn't restricted"),
        Err(error) => failed(error),
    }
}
