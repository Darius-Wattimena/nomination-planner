//! The answers of the Kotlin `DefaultExceptionHandler` and Spring's own `ResponseStatusException` handling, as problems.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::auth::extract::problem;

/// Why a request of a route failed
#[derive(Debug)]
pub enum ApiError {
    /// 400, like a parameter that is missing or can't be converted
    BadRequest(String),
    /// 404, like a beatmap that isn't on the planner
    NotFound(String),
    /// 500: something that went wrong in the planner itself. Logged, the details aren't shown.
    Internal(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            ApiError::BadRequest(detail) => problem(StatusCode::BAD_REQUEST, &detail),
            ApiError::NotFound(detail) => problem(StatusCode::NOT_FOUND, &detail),
            ApiError::Internal(error) => {
                // TODO(phase 4): also to the developer on Discord, as DefaultExceptionHandler does
                tracing::error!("Unhandled exception occurred: {error}");
                problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong on the planner. Try again later.",
                )
            }
        }
    }
}

impl From<crate::store::StoreError> for ApiError {
    fn from(error: crate::store::StoreError) -> Self {
        ApiError::Internal(error.to_string())
    }
}
