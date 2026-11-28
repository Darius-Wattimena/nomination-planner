//! The backend of the osu! Nomination Planner, the Rust rewrite of `backend/`. See `docs/rust-rewrite.md`.

pub mod auth;
pub mod config;
pub mod discord;
pub mod model;
pub mod osu;
pub mod routes;
pub mod service;
pub mod store;
pub mod tasks;

use axum::Router;

/// The whole application as configured: connects to MongoDB and gives the router that answers HTTP. For tests that start the
/// backend in-process, like the replay of `contract/` in `tests/contract.rs`.
pub async fn app(
    config: &config::Config,
) -> Result<Router, Box<dyn std::error::Error + Send + Sync>> {
    let db = store::connect(&config.mongodb).await?;
    Ok(routes::router(routes::AppState { db }))
}
