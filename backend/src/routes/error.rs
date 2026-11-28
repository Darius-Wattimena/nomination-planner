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
    /// 409, like a beatmap that is already on the planner
    Conflict(String),
    /// Any other status, with this detail
    Problem(StatusCode, String),
    /// 415 for a body of this Content-Type, telling in `Accept` which types are
    UnsupportedMediaType {
        content_type: String,
        accept: &'static str,
    },
    /// osu! no longer accepts the login: 401 "Please log in again". The route ends the session first, see
    /// `auth::Login::end_session`.
    LoginExpired,
    /// osu! gave no clear answer in time: 503
    OsuUnavailable(String),
    /// 500: something that went wrong in the planner itself. Logged, the details aren't shown.
    Internal(String),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            ApiError::BadRequest(detail) => problem(StatusCode::BAD_REQUEST, &detail),
            ApiError::NotFound(detail) => problem(StatusCode::NOT_FOUND, &detail),
            ApiError::Conflict(detail) => problem(StatusCode::CONFLICT, &detail),
            ApiError::Problem(status, detail) => problem(status, &detail),
            ApiError::UnsupportedMediaType {
                content_type,
                accept,
            } => {
                let mut response = problem(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    &format!("Content-Type '{content_type}' is not supported."),
                );
                response.headers_mut().insert(
                    axum::http::header::ACCEPT,
                    axum::http::HeaderValue::from_static(accept),
                );
                response
            }
            ApiError::LoginExpired => problem(StatusCode::UNAUTHORIZED, "Please log in again"),
            ApiError::OsuUnavailable(reason) => {
                tracing::warn!("osu! is unavailable: {reason}");
                problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "osu! can't be reached right now. Try again in a moment.",
                )
            }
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

impl From<crate::auth::TokenError> for ApiError {
    fn from(error: crate::auth::TokenError) -> Self {
        match error {
            crate::auth::TokenError::Expired => ApiError::LoginExpired,
            crate::auth::TokenError::Unavailable(reason) => ApiError::OsuUnavailable(reason),
        }
    }
}

impl From<crate::service::ServiceError> for ApiError {
    fn from(error: crate::service::ServiceError) -> Self {
        use crate::osu::OsuError;
        use crate::service::ServiceError;
        match error {
            ServiceError::Osu(OsuError::LoginExpired) => ApiError::LoginExpired,
            ServiceError::Osu(OsuError::Unavailable { message, .. }) => {
                ApiError::OsuUnavailable(message)
            }
            ServiceError::NoToken => {
                ApiError::OsuUnavailable("osu! gave no token to the planner".to_owned())
            }
            ServiceError::Store(error) => ApiError::Internal(error.to_string()),
        }
    }
}
