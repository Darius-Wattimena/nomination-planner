//! What a route needs of whoever calls it, as an extractor: `@RolesAllowed` and `SessionRolesFilter` of the Kotlin backend.
//!
//! ```ignore
//! async fn add(login: Authorized<Editor>, ...) -> ... { login.access_token().await? ... }
//! ```
//!
//! Someone not logged in gets 401 with an empty body, someone without the role 403 "You are not allowed to do this", as the
//! Kotlin backend answers. The roles are looked up on every request, so a change counts straight away, and someone the
//! planner no longer knows is not logged in.

use std::marker::PhantomData;
use std::ops::Deref;

use axum::Json;
use axum::extract::FromRequestParts;
use axum::http::header::CONTENT_TYPE;
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::Auth;
use super::session::{CurrentSession, SessionKey};
use super::tokens::TokenError;
use super::user::{Permission, RolePermission};
use crate::model::User;

/// A problem as Spring's `ProblemDetail` writes it, in the order the recorded answers have
pub fn problem(status: StatusCode, detail: &str) -> Response {
    #[derive(Serialize)]
    struct Problem<'a> {
        detail: &'a str,
        status: u16,
        title: &'a str,
    }
    let body = Problem {
        detail,
        status: status.as_u16(),
        title: status.canonical_reason().unwrap_or(""),
    };
    let mut response = (status, Json(body)).into_response();
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    response
}

/// Why a request is refused
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    /// Not logged in: 401 with an empty body
    NotLoggedIn,
    /// Logged in without the role: 403
    Forbidden,
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        match self {
            AuthError::NotLoggedIn => StatusCode::UNAUTHORIZED.into_response(),
            AuthError::Forbidden => {
                problem(StatusCode::FORBIDDEN, "You are not allowed to do this")
            }
        }
    }
}

/// Someone logged in, whatever their roles (`authenticated()`), with what the planner knows of them right now.
#[derive(Clone)]
pub struct Login {
    pub user: std::sync::Arc<User>,
    pub permission: RolePermission,
    /// To send along in the `X-CSRF-TOKEN` header with every change
    pub csrf_token: String,
    session: SessionKey,
    auth: Auth,
}

impl Login {
    pub fn osu_id(&self) -> &crate::model::Id {
        &self.user.osu_id
    }

    /// Their own osu! token, to ask osu! something on their behalf. Renewed with osu! when needed, so only asked for when
    /// needed. When osu! no longer accepts the login, this ends the session: they have to log in again.
    pub async fn access_token(&self) -> Result<String, TokenError> {
        let token = self.auth.tokens().find(&self.osu_id().to_string()).await;
        if token == Err(TokenError::Expired) {
            self.auth.sessions().end(&self.session).await;
        }
        token
    }

    /// Ends their session, like when osu! no longer accepts their login while asking osu! something on their behalf
    pub async fn end_session(&self) {
        self.auth.sessions().end(&self.session).await;
    }

    async fn of(parts: &Parts) -> Option<Self> {
        let auth = parts.extensions.get::<Auth>()?;
        let CurrentSession::LoggedIn {
            key,
            osu_id,
            csrf_token,
            ..
        } = parts.extensions.get::<CurrentSession>()?
        else {
            return None;
        };
        let user = auth.users().find_user(osu_id).await?;
        let permission = RolePermission::of_user(Some(&user), &auth.settings().developers);
        Some(Self {
            user,
            permission,
            csrf_token: csrf_token.clone(),
            session: key.clone(),
            auth: auth.clone(),
        })
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Login {
    type Rejection = AuthError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Login::of(parts).await.ok_or(AuthError::NotLoggedIn)
    }
}

/// A role a route can need, see [`Authorized`]
pub trait Role: Send + Sync + 'static {
    const PERMISSION: Permission;
}

/// `@RolesAllowed(RolePermission.VIEWER)`
pub struct Viewer;
/// `@RolesAllowed(RolePermission.EDITOR)`
pub struct Editor;
/// `@RolesAllowed(RolePermission.ADMIN)`
pub struct Admin;
/// `@RolesAllowed(RolePermission.DEVELOPER)`
pub struct Developer;

impl Role for Viewer {
    const PERMISSION: Permission = Permission::Viewer;
}
impl Role for Editor {
    const PERMISSION: Permission = Permission::Editor;
}
impl Role for Admin {
    const PERMISSION: Permission = Permission::Admin;
}
impl Role for Developer {
    const PERMISSION: Permission = Permission::Developer;
}

/// Someone logged in with role `R`: `Authorized<Editor>` is `@RolesAllowed(RolePermission.EDITOR)`.
pub struct Authorized<R: Role> {
    pub login: Login,
    role: PhantomData<R>,
}

impl<R: Role> Deref for Authorized<R> {
    type Target = Login;

    fn deref(&self) -> &Login {
        &self.login
    }
}

impl<S: Send + Sync, R: Role> FromRequestParts<S> for Authorized<R> {
    type Rejection = AuthError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let login = Login::of(parts).await.ok_or(AuthError::NotLoggedIn)?;
        if !login.permission.allows(R::PERMISSION) {
            return Err(AuthError::Forbidden);
        }
        Ok(Self {
            login,
            role: PhantomData,
        })
    }
}

/// An unknown path: 401 for anyone not logged in like every endpoint (`anyRequest().authenticated()`), else 404 as Spring
/// answers a missing static resource.
pub async fn not_found(login: Option<Login>, uri: Uri) -> Response {
    refuse_unknown(login.as_ref(), uri.path())
}

/// The answer of [`not_found`], for a route that turns out to have nothing at a path
pub fn refuse_unknown(login: Option<&Login>, path: &str) -> Response {
    if login.is_none() {
        return AuthError::NotLoggedIn.into_response();
    }
    let path = path.trim_start_matches('/');
    problem(
        StatusCode::NOT_FOUND,
        &format!("No static resource {path}."),
    )
}

/// `Option<Login>`: someone logged in or not, for what anybody may ask, like `/v2/session`. Never refuses.
impl<S: Send + Sync> axum::extract::OptionalFromRequestParts<S> for Login {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> Result<Option<Self>, Self::Rejection> {
        Ok(Login::of(parts).await)
    }
}
