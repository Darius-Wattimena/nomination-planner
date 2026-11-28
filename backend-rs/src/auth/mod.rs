//! osu! login, sessions, CSRF, CORS and roles: what Spring Security and Spring Session did for the Kotlin backend
//! (`SecurityConfig`, `LoginConfig`, `auth/`, `RoleUtil`).
//!
//! How it fits together, outermost first, see [`layer`]:
//!
//! 1. [`headers`]: the security headers on every answer.
//! 2. [`cors`]: the website's origins, refusing others like Spring's `DefaultCorsProcessor`.
//! 3. [`session`]: finds the session of the `PLANNER_SESSION` cookie in memory, checks the CSRF token of a change, and gives
//!    the request a [`CurrentSession`] for the extractors.
//! 4. The routes state what they need with an extractor of [`extract`]: [`Authorized<Viewer>`](Authorized) and the other
//!    roles, [`Login`] for anyone logged in, or `Option<Login>` for `/v2/session`.
//!
//! Logging in itself is in `routes/login.rs`, with the osu! side in [`oauth`] and the osu! tokens of logged-in users in
//! [`tokens`]. The users come from a [`LoginUsers`], the planner's own being `service::login_users::StoreLoginUsers` on the
//! user store.
//!
//! # What Spring Security did without being asked, and how this covers it
//!
//! | Protection | Spring | Here |
//! |---|---|---|
//! | **OAuth state** against login CSRF (someone's browser finishing a login an attacker started) | Random state kept in the session, compared on the callback | 32 random bytes kept with the login in progress of the browser's cookie, compared in constant time; a callback without a login in progress, or with another state, fails. A matching callback uses it up, so it can't be replayed ([`session::Sessions::take_login`]) |
//! | **PKCE** | `S256` code challenge, verifier kept in the session | The same, with `oauth2`'s `PkceCodeChallenge::new_random_sha256` ([`oauth`]) |
//! | **Session fixation** | A new session id when logging in | Logging in always makes a new session with a new id and ends the one the browser had, logged in or not ([`session::Sessions::log_in`]) |
//! | **Open redirect** after logging in | `LoginFlow` only takes a page of the website | The same rule, also refusing control characters, so nothing can be put in the `Location` header ([`oauth::page_to_return_to`]) |
//! | **Session cookie flags** | `HttpOnly`, `SameSite=Lax`, `Secure` with `login.secure-cookie`, `Path=/`, until the browser closes | The same, written by [`session::session_cookie`] |
//! | **Session ids** | Random UUID, sessions stored as they are | 32 random bytes (256 bits) from a CSPRNG. Only their SHA-256 is stored and kept in memory, so the database or a memory dump doesn't give anyone a session |
//! | **Forged or unknown session cookies** | Not found, so not logged in | Not found, so not logged in, without asking MongoDB: every live session is in memory |
//! | **Session lifetime** | 30 days without using it, 30 minutes for a login in progress | The same. Expiry is checked on every request; MongoDB removes expired sessions with a TTL index |
//! | **Logout** | `POST /v2/logout` (CSRF checked), ends the session, clears the cookie, 204 | The same |
//! | **CSRF** on changes | Token in the session, `X-CSRF-TOKEN` header on every method but GET, HEAD, TRACE and OPTIONS, only once there is a session | The same, compared in constant time. A missing or wrong token answers 403 "You are not allowed to do this", like the other refusals of someone logged in, where the Kotlin backend answered 401 with an empty body (quirk 1, fixed) |
//! | **No session without logging in** | Every anonymous request to a protected endpoint made one (quirk 2) | Fixed: only starting a login makes one, and it is kept in memory only, at most [`session::MAX_LOGINS_IN_PROGRESS`] |
//! | **Authorization header** | Ignored, only the session counts | Ignored, only the cookie is read |
//! | **Every endpoint needs a login unless it says otherwise** | `anyRequest().authenticated()` | Each route takes an extractor stating its role; an unknown path answers 401 to anyone not logged in ([`extract::not_found`]). A route without an extractor is public, so a new route has to state one (see "Needs" below) |
//! | **Roles from right now** | `SessionRolesFilter` looks the user up on every request, someone the planner doesn't know is not logged in | The same, in [`extract`] |
//! | **401 and 403 answers** | 401 with an empty body, 403 with a problem "You are not allowed to do this" | The same ([`extract::AuthError`]) |
//! | **CORS** | Only the `cors.uris` origins, methods and headers, with credentials; anything else 403 "Invalid CORS request" | The same, with the same answers ([`cors`]) |
//! | **Security headers** | `Cache-Control: no-cache, no-store, max-age=0, must-revalidate`, `Pragma`, `Expires`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `X-XSS-Protection: 0` | The same, unless a route set its own caching ([`headers`]). Spring only adds HSTS to requests that reach it over https, which never happens behind nginx, so neither does this |
//! | **osu! tokens** | Stored per user, refreshed a minute before they expire, removed when osu! refuses the refresh | The same, in the same `osuLogins` documents, one refresh at a time per user ([`tokens`]) |
//! | **HTTP client to osu!** | Spring's `RestClient` | `reqwest` without following redirects (as `oauth2` advises against SSRF), with a timeout |
//!
//! # Differences on purpose
//!
//! - A missing or wrong CSRF token answers 403 instead of Kotlin's 401 (quirk 1), so the website retries with a new token
//!   instead of thinking the user logged out.
//! - No session until someone starts logging in (quirk 2); a login in progress is not written to MongoDB, so a restart during
//!   a login sends that browser to `/login?failed`.
//! - Sessions are kept in memory and loaded once at the start, so the backend runs as one instance, as it already does for
//!   the beatmaps. Each is written when it starts and ends, and its expiry at most once a day ([`session`]).
//! - Sessions are in `rustSessions`, so the Kotlin backend's `sessions` stay as they are. Everyone logs in once at the switch.
//!
//! # Still to do
//!
//! - The Discord message of a login (`AuthService.logLogin`) goes through [`LoginUsers::report_login`]: the planner's own
//!   (`service::login_users::StoreLoginUsers`) sends it with `Services.discord`, which is `NoDiscord` until Discord is wired.

pub mod cors;
pub mod extract;
pub mod headers;
pub mod oauth;
pub mod session;
pub mod tokens;
pub mod user;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::middleware;
use mongodb::Database;

pub use extract::{Admin, AuthError, Authorized, Developer, Editor, Login, Viewer};
pub use session::CurrentSession;
pub use tokens::TokenError;
pub use user::{InMemoryUsers, LoginReport, LoginUsers, Permission, RolePermission};

use crate::config::Config;

/// A future that can be kept in a trait object, for the async methods of [`LoginUsers`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The name of the session cookie, as Spring Session's `cookieSerializer` named it
pub const SESSION_COOKIE: &str = "PLANNER_SESSION";

/// The header the website sends the CSRF token in, which it gets from `/v2/session`
pub const CSRF_HEADER: &str = "x-csrf-token";

/// What logging in needs of the settings
#[derive(Debug, Clone)]
pub struct AuthSettings {
    pub client_id: String,
    pub client_secret: String,
    /// Empty for `/login/oauth2/code/osu` on the address the backend is reached on
    pub redirect_uri: String,
    pub osu_url: String,
    /// The website, to send someone back to once they logged in
    pub website_url: String,
    pub secure_cookie: bool,
    /// The osu! ids of the users that may do everything
    pub developers: Vec<String>,
    pub cors: cors::CorsSettings,
}

impl AuthSettings {
    pub fn from_config(config: &Config) -> Self {
        Self {
            client_id: config.osu.client_id.clone(),
            client_secret: config.osu.client_secret.clone(),
            redirect_uri: config.osu.redirect_uri.clone(),
            osu_url: config.osu.base_url.trim_end_matches('/').to_string(),
            website_url: config.login.website_url.clone(),
            secure_cookie: config.login.secure_cookie,
            developers: split_list(&config.planner.developers),
            cors: cors::CorsSettings::from_config(&config.cors),
        }
    }
}

/// A comma separated setting as Spring splits it into a list, without the empty parts
pub(crate) fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Everything logging in needs, shared by every request.
#[derive(Clone)]
pub struct Auth(Arc<AuthInner>);

pub(crate) struct AuthInner {
    pub(crate) settings: AuthSettings,
    pub(crate) sessions: session::Sessions,
    pub(crate) users: Arc<dyn LoginUsers>,
    pub(crate) tokens: tokens::OsuTokens,
    pub(crate) osu: oauth::OsuOAuth,
    pub(crate) clock: Clock,
}

impl Auth {
    /// Loads the sessions that haven't expired from MongoDB, and makes sure MongoDB removes them once they expire.
    pub async fn new(
        settings: AuthSettings,
        db: &Database,
        users: Arc<dyn LoginUsers>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let clock = Clock::default();
        let osu = oauth::OsuOAuth::new(&settings)?;
        let sessions = session::Sessions::load(db, clock.clone()).await?;
        let tokens = tokens::OsuTokens::new(db, osu.clone());
        Ok(Self(Arc::new(AuthInner {
            settings,
            sessions,
            users,
            tokens,
            osu,
            clock,
        })))
    }

    pub fn settings(&self) -> &AuthSettings {
        &self.0.settings
    }

    pub fn users(&self) -> &Arc<dyn LoginUsers> {
        &self.0.users
    }

    pub fn tokens(&self) -> &tokens::OsuTokens {
        &self.0.tokens
    }

    pub fn sessions(&self) -> &session::Sessions {
        &self.0.sessions
    }

    pub(crate) fn osu(&self) -> &oauth::OsuOAuth {
        &self.0.osu
    }

    /// Moves the clock of the sessions forward, for the tests of their expiry.
    #[doc(hidden)]
    pub fn advance_clock(&self, by: Duration) {
        self.0.clock.advance(by);
    }
}

/// Puts logging in around `router`: the security headers, CORS, the session and CSRF, see the module's documentation.
pub fn layer(router: Router, auth: Auth) -> Router {
    router
        .layer(middleware::from_fn_with_state(
            auth.clone(),
            session::middleware,
        ))
        .layer(middleware::from_fn_with_state(auth, cors::middleware))
        .layer(middleware::from_fn(headers::middleware))
}

/// The time of the sessions, which the tests can move forward.
#[derive(Clone, Default)]
pub(crate) struct Clock(Arc<AtomicU64>);

impl Clock {
    pub(crate) fn now(&self) -> SystemTime {
        SystemTime::now() + Duration::from_secs(self.0.load(Ordering::Relaxed))
    }

    fn advance(&self, by: Duration) {
        self.0.fetch_add(by.as_secs(), Ordering::Relaxed);
    }
}
