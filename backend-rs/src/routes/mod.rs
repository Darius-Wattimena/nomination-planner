//! The HTTP endpoints, one file per controller of the Kotlin backend.

mod health;
pub mod login;
pub mod session;

use axum::Router;
use axum::routing::get;
use mongodb::Database;

use crate::auth::{self, Auth};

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
pub fn router_with_auth(state: AppState, auth: Auth) -> Router {
    let routes = router(state)
        .merge(login::router())
        .merge(session::router())
        .fallback(auth::extract::not_found);
    auth::layer(routes, auth)
}
