//! `/v2/session`: who is logged in on this browser, like the Kotlin `SessionController`. Logging in itself is in `login.rs`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

use crate::auth::{Login, RolePermission};
use crate::model::User;

pub fn router() -> Router {
    Router::new().route("/v2/session", get(find))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Session<'a> {
    user: &'a User,
    permission: &'a RolePermission,
    /// To send along in the `X-CSRF-TOKEN` header with every change
    csrf_token: &'a str,
}

/// 204 when nobody is logged in, also for someone the planner no longer knows
async fn find(login: Option<Login>) -> Response {
    match login {
        Some(login) => Json(Session {
            user: &login.user,
            permission: &login.permission,
            csrf_token: &login.csrf_token,
        })
        .into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}
