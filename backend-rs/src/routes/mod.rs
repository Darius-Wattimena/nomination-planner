//! The HTTP endpoints, one file per controller of the Kotlin backend.

mod health;

use axum::Router;
use axum::routing::get;
use mongodb::Database;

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
