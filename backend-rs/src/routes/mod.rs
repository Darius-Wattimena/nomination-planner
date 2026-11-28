//! The HTTP endpoints, one file per controller of the Kotlin backend.

pub mod admin;
pub mod beatmap;
pub mod body;
pub mod developer;
pub mod error;
mod health;
pub mod login;
pub mod params;
pub mod planner;
pub mod profile;
pub mod session;

use std::sync::Arc;

use axum::Router;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mongodb::Database;

use crate::auth::{self, Auth};
use crate::service::Services;
use crate::service::reading::Reading;

/// What every endpoint can reach.
#[derive(Clone)]
pub struct AppState {
    pub db: Database,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/actuator/health", get(health::health))
        .with_state(state)
}

/// Every route with logging in around them: security headers, CORS, the session and CSRF, see `auth`. An unknown path is
/// refused like a route that needs a login.
pub fn router_with_auth(
    state: AppState,
    auth: Auth,
    reading: Arc<Reading>,
    services: &Services,
    admin: admin::AdminState,
    developer: developer::DeveloperTools,
) -> Router {
    let routes = router(state)
        .nest("/v2/admin", admin::router(admin))
        .merge(login::router())
        .merge(session::router())
        .merge(planner::router(reading.clone()))
        .merge(beatmap::router(reading.clone(), services))
        .merge(profile::router(reading, services))
        .merge(developer::router(developer))
        .fallback(auth::extract::not_found)
        .method_not_allowed_fallback(method_not_allowed);
    auth::layer(routes, auth)
}

/// A path that is known with another method: 401 for anyone not logged in like every endpoint, else 405 as Spring answers
async fn method_not_allowed(login: Option<auth::Login>, method: Method) -> Response {
    if login.is_none() {
        return auth::AuthError::NotLoggedIn.into_response();
    }
    auth::extract::problem(
        StatusCode::METHOD_NOT_ALLOWED,
        &format!("Method '{method}' is not supported."),
    )
}
