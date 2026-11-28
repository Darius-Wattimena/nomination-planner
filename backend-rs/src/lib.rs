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
