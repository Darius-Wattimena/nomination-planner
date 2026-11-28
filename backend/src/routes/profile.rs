//! `/v2/profile`: the pairings of a profile and the modes someone is interested in, like the Kotlin `ProfileController`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{FromRef, Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};

use super::body;
use super::error::ApiError;
use crate::auth::{Authorized, Viewer};
use crate::model::{Gamemode, Id};
use crate::service::reading::Reading;
use crate::service::{Services, UserService};

#[derive(Clone)]
pub struct ProfileState {
    pub reading: Arc<Reading>,
    pub users: Arc<UserService>,
}

impl FromRef<ProfileState> for Arc<Reading> {
    fn from_ref(state: &ProfileState) -> Self {
        state.reading.clone()
    }
}

pub fn router(reading: Arc<Reading>, services: &Services) -> Router {
    Router::new()
        .route("/v2/profile/{id}/pairing", get(pairing))
        .route("/v2/profile/me/interests", put(save_interests))
        .with_state(ProfileState {
            reading,
            users: services.user_service.clone(),
        })
}

async fn pairing(
    _: Authorized<Viewer>,
    State(reading): State<Arc<Reading>>,
    Path(id): Path<String>,
) -> Response {
    Json(reading.profile.get_user_pairing(&Id::from(id.as_str()))).into_response()
}

/// The modes someone without a role in a mode chose to follow, an empty list forgets them
async fn save_interests(
    login: Authorized<Viewer>,
    State(state): State<ProfileState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let interests: Vec<Gamemode> = body::json(&headers, &body)?;
    let user = state
        .users
        .save_interests(login.osu_id(), &interests)
        .await?
        .ok_or_else(|| ApiError::NotFound("Unknown user".to_owned()))?;
    Ok(Json(user).into_response())
}
