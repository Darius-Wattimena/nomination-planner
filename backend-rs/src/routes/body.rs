//! Request bodies read the way Spring reads `@RequestBody`, with the same answers when the type isn't accepted or the body
//! can't be read.

use axum::body::Bytes;
use axum::http::HeaderMap;
use axum::http::header::CONTENT_TYPE;
use serde::de::DeserializeOwned;

use super::error::ApiError;

/// The Content-Type as sent, `application/octet-stream` without one as Spring takes it
fn content_type(headers: &HeaderMap) -> String {
    headers
        .get(CONTENT_TYPE)
        .and_then(|it| it.to_str().ok())
        .map(str::trim)
        .filter(|it| !it.is_empty())
        .unwrap_or("application/octet-stream")
        .to_owned()
}

/// The type and subtype, lowercase, without parameters like the charset
fn media_type(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn not_supported(content_type: String, accept: &'static str) -> ApiError {
    ApiError::UnsupportedMediaType {
        content_type,
        accept,
    }
}

fn unreadable() -> ApiError {
    ApiError::BadRequest("Failed to read request".to_owned())
}

/// A JSON body (`application/json` or `application/*+json`), required
pub fn json<T: DeserializeOwned>(headers: &HeaderMap, body: &Bytes) -> Result<T, ApiError> {
    let content_type = content_type(headers);
    let media = media_type(&content_type);
    let is_json = media == "application/json"
        || (media.starts_with("application/") && media.ends_with("+json"));
    if !is_json {
        return Err(not_supported(
            content_type,
            "application/json, application/*+json",
        ));
    }
    serde_json::from_slice(body).map_err(|_| unreadable())
}

/// A text body of an endpoint that only `consumes = ["text/plain"]`, empty when there is none
pub fn plain_text(headers: &HeaderMap, body: &Bytes) -> Result<String, ApiError> {
    let content_type = content_type(headers);
    if media_type(&content_type) != "text/plain" {
        return Err(not_supported(content_type, "text/plain"));
    }
    Ok(String::from_utf8_lossy(body).into_owned())
}
