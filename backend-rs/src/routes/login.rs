//! Logging in with osu! and out, like Spring Security's `oauth2Login` and `logout` with the Kotlin backend's `LoginFlow`.
//!
//! The website sends the browser to `/oauth2/authorization/osu?returnTo=/page`, osu! sends it back to
//! `/login/oauth2/code/osu`, and the browser ends up on that page of the website, logged in. Anything going wrong ends on
//! `/login?failed` of the website.

use std::collections::HashMap;

use axum::extract::Query;
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use oauth2::{PkceCodeChallenge, TokenResponse};

use crate::auth::extract::refuse_unknown;
use crate::auth::oauth::{CALLBACK_PATH, page_to_return_to};
use crate::auth::session::{
    LoginInProgress, random_secret, removed_session_cookie, session_cookie,
};
use crate::auth::{Auth, CurrentSession, Login, LoginReport};
use crate::model::User;

pub fn router() -> Router {
    Router::new()
        .route("/oauth2/authorization/osu", get(start))
        .route(CALLBACK_PATH, get(callback))
        .route("/v2/logout", post(logout))
}

/// Sends the browser to osu! to log in, remembering the page of the website to go back to.
async fn start(
    Extension(auth): Extension<Auth>,
    Extension(current): Extension<CurrentSession>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let (code_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    let state = random_secret();
    let redirect_uri = auth.osu().redirect_uri(&headers);
    let url = auth
        .osu()
        .authorize_url(&state, code_challenge.as_str(), &redirect_uri);

    let login = LoginInProgress::new(
        state,
        pkce_verifier.into_secret(),
        redirect_uri,
        page_to_return_to(query.get("returnTo").map(String::as_str)),
    );
    let mut response = redirect(&url);
    if let Some(id) = auth.sessions().start_login(&current, login) {
        response.headers_mut().append(
            SET_COOKIE,
            session_cookie(&id, auth.settings().secure_cookie),
        );
    }
    response
}

/// osu! sending the browser back: with a code once someone logged in there, or an error.
async fn callback(
    Extension(auth): Extension<Auth>,
    Extension(current): Extension<CurrentSession>,
    Query(query): Query<HashMap<String, String>>,
    login: Option<Login>,
    uri: Uri,
) -> Response {
    let state = query.get("state");
    let code = query.get("code");
    let error = query.get("error");
    // Spring only takes it as osu! answering with a state and either a code or an error, anything else is an unknown page
    let Some(state) = state.filter(|_| code.is_some() || error.is_some()) else {
        return refuse_unknown(login.as_ref(), uri.path());
    };
    // Someone choosing not to log in at osu! isn't an error worth reporting
    let report = error.is_none_or(|error| error != "access_denied");

    // Only a login this browser started, and only once
    let Some(started) = current
        .key()
        .and_then(|key| auth.sessions().take_login(key, state))
    else {
        return failed(&auth, report.then_some("authorization_request_not_found")).await;
    };
    let code = match (code, error) {
        (_, Some(error)) => {
            return failed(&auth, report.then_some(&format!("osu! answered {error}"))).await;
        }
        (Some(code), None) => code,
        (None, None) => unreachable!("checked above"),
    };

    match finish(&auth, &current, &started, code).await {
        Ok((user, id)) => {
            auth.users()
                .report_login(LoginReport::LoggedIn(&user))
                .await;
            let mut response = redirect(&format!("{}{}", website(&auth), started.return_to));
            response.headers_mut().append(
                SET_COOKIE,
                session_cookie(&id, auth.settings().secure_cookie),
            );
            response
        }
        Err(reason) => failed(&auth, Some(&reason)).await,
    }
}

/// Asks osu! who logged in, brings what the planner knows of them up to date, keeps their tokens and logs them in with a
/// new session. Gives the user and the id of the session.
async fn finish(
    auth: &Auth,
    current: &CurrentSession,
    started: &LoginInProgress,
    code: &str,
) -> Result<(std::sync::Arc<User>, String), String> {
    let token = auth
        .osu()
        .exchange_code(code, &started.pkce_verifier, &started.redirect_uri)
        .await?;
    let access_token = token.access_token().secret();
    let osu_id = auth.osu().me(access_token).await?;

    let user = match auth.users().save_from_osu(access_token, &osu_id).await {
        Some(user) => user,
        // Use what the planner knows when osu! is unavailable
        None => auth
            .users()
            .find_user(&osu_id)
            .await
            .ok_or_else(|| "[unknown_user] osu! did not tell who logged in".to_string())?,
    };

    let user_id = user.osu_id.to_string();
    auth.tokens()
        .save_login(&user_id, &token)
        .await
        .map_err(|error| format!("Can't keep the osu! tokens: {error}"))?;
    let id = auth
        .sessions()
        .log_in(current.key(), &user_id, &user.username)
        .await
        .map_err(|error| format!("Can't keep the session: {error}"))?;
    Ok((user, id))
}

async fn failed(auth: &Auth, report: Option<&str>) -> Response {
    if let Some(reason) = report {
        auth.users().report_login(LoginReport::Failed(reason)).await;
    }
    redirect(&format!("{}/login?failed", website(auth)))
}

fn website(auth: &Auth) -> &str {
    auth.settings().website_url.trim_end_matches('/')
}

/// 302 like `sendRedirect`. Anything that can't be in a header is percent-encoded, like a page with an accent.
fn redirect(url: &str) -> Response {
    let mut location = String::with_capacity(url.len());
    for byte in url.bytes() {
        if byte.is_ascii_graphic() {
            location.push(byte as char);
        } else {
            location.push_str(&format!("%{byte:02X}"));
        }
    }
    let location = HeaderValue::from_str(&location).expect("only visible ASCII is left");
    (StatusCode::FOUND, [(LOCATION, location)]).into_response()
}

/// Ends the session, 204 also without one. The CSRF token was checked on the way in.
async fn logout(
    Extension(auth): Extension<Auth>,
    Extension(current): Extension<CurrentSession>,
) -> Response {
    let Some(key) = current.key() else {
        return StatusCode::NO_CONTENT.into_response();
    };
    auth.sessions().end(key).await;
    (
        StatusCode::NO_CONTENT,
        [(
            SET_COOKIE,
            removed_session_cookie(auth.settings().secure_cookie),
        )],
    )
        .into_response()
}
