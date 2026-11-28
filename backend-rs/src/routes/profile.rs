//! `/v2/profile`: the pairings of a profile, like the reading half of the Kotlin `ProfileController`.
//!
//! TODO(phase 4): `PUT /v2/profile/me/interests`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};

use crate::auth::{Authorized, Viewer};
use crate::model::Id;
use crate::service::reading::Reading;

pub fn router(reading: Arc<Reading>) -> Router {
    Router::new()
        .route("/v2/profile/{id}/pairing", get(pairing))
        .with_state(reading)
}

async fn pairing(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    Path(id): Path<String>,
) -> Response {
    Json(reading.profile.get_user_pairing(&Id::from(id.as_str()))).into_response()
}
