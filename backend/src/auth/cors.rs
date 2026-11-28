//! CORS for the website, from the `cors.*` settings, answering like Spring's `DefaultCorsProcessor`: the website's origins
//! may send the session cookie along; another origin, method or header gets 403 "Invalid CORS request", also for a request
//! that isn't a preflight. Not `tower-http`'s CORS layer, which leaves refusing to the browser.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
    ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD,
    HOST, ORIGIN, VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::{Auth, split_list};
use crate::config::Cors;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsSettings {
    /// Without a trailing slash
    pub origins: Vec<String>,
    pub methods: Vec<String>,
    pub headers: Vec<String>,
}

impl CorsSettings {
    pub fn from_config(cors: &Cors) -> Self {
        Self {
            origins: split_list(&cors.uris)
                .into_iter()
                .map(|origin| origin.trim_end_matches('/').to_string())
                .collect(),
            methods: split_list(&cors.methods),
            headers: split_list(&cors.headers),
        }
    }

    fn allows_origin(&self, origin: &str) -> bool {
        let origin = origin.trim_end_matches('/');
        self.origins
            .iter()
            .any(|allowed| allowed == "*" || allowed.eq_ignore_ascii_case(origin))
    }

    fn allows_method(&self, method: &str) -> bool {
        self.methods
            .iter()
            .any(|allowed| allowed == "*" || allowed == method)
    }

    /// Spring's `checkHeaders`: the requested headers that are allowed, `None` when none of them is
    fn allowed_headers(&self, requested: &[String]) -> Option<Vec<String>> {
        if requested.is_empty() {
            return Some(Vec::new());
        }
        let any = self.headers.iter().any(|allowed| allowed == "*");
        let allowed: Vec<String> = requested
            .iter()
            .filter(|header| {
                any || self
                    .headers
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(header))
            })
            .cloned()
            .collect();
        (!allowed.is_empty()).then_some(allowed)
    }
}

pub async fn middleware(State(auth): State<Auth>, request: Request, next: Next) -> Response {
    let cors = &auth.settings().cors;
    let headers = request.headers();
    let origin = headers
        .get(ORIGIN)
        .and_then(|origin| origin.to_str().ok())
        .filter(|origin| !is_same_origin(origin, headers))
        .map(str::to_string);
    let Some(origin) = origin else {
        return with_vary(next.run(request).await);
    };

    let preflight_method = (request.method() == Method::OPTIONS)
        .then(|| headers.get(ACCESS_CONTROL_REQUEST_METHOD))
        .flatten()
        .map(|method| method.to_str().unwrap_or_default().to_string());
    let method = preflight_method
        .clone()
        .unwrap_or_else(|| request.method().as_str().to_string());
    let requested_headers: Vec<String> = if preflight_method.is_some() {
        headers
            .get_all(ACCESS_CONTROL_REQUEST_HEADERS)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|header| !header.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };

    let allowed_headers = cors.allowed_headers(&requested_headers);
    let (Some(allowed_headers), true, true) = (
        allowed_headers,
        cors.allows_origin(&origin),
        cors.allows_method(&method),
    ) else {
        return with_vary(
            (StatusCode::FORBIDDEN, Body::from("Invalid CORS request")).into_response(),
        );
    };

    let mut response = if preflight_method.is_some() {
        let mut response = StatusCode::OK.into_response();
        let response_headers = response.headers_mut();
        insert(
            response_headers,
            ACCESS_CONTROL_ALLOW_METHODS,
            &cors.methods.join(","),
        );
        if !allowed_headers.is_empty() {
            insert(
                response_headers,
                ACCESS_CONTROL_ALLOW_HEADERS,
                &allowed_headers.join(", "),
            );
        }
        response
    } else {
        next.run(request).await
    };
    let response_headers = response.headers_mut();
    insert(response_headers, ACCESS_CONTROL_ALLOW_ORIGIN, &origin);
    response_headers.insert(
        ACCESS_CONTROL_ALLOW_CREDENTIALS,
        HeaderValue::from_static("true"),
    );
    with_vary(response)
}

fn insert(headers: &mut HeaderMap, name: axum::http::HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

/// An answer depends on these, for caches in between
fn with_vary(mut response: Response) -> Response {
    for name in [
        "Origin",
        "Access-Control-Request-Method",
        "Access-Control-Request-Headers",
    ] {
        let present = response
            .headers()
            .get_all(VARY)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|value| value.trim().eq_ignore_ascii_case(name));
        if !present {
            response
                .headers_mut()
                .append(VARY, HeaderValue::from_static(name));
        }
    }
    response
}

/// Spring's `CorsUtils.isCorsRequest`: an origin of the backend itself is no CORS request. The backend is reached over
/// plain http, behind nginx.
fn is_same_origin(origin: &str, headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(HOST).and_then(|host| host.to_str().ok()) else {
        return false;
    };
    let Some(rest) = origin.strip_prefix("http://") else {
        return false;
    };
    with_port(rest).eq_ignore_ascii_case(&with_port(host))
}

fn with_port(host: &str) -> String {
    let has_port = host.rsplit_once(':').is_some_and(|(_, port)| {
        !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
    });
    if has_port {
        host.to_string()
    } else {
        format!("{host}:80")
    }
}
