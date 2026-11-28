//! Sessions: who is logged in on a browser, through the `PLANNER_SESSION` cookie. Also checks the CSRF token of changes.
//!
//! Like Spring Session's, a session lasts 30 days after it was last used, and the cookie lasts until the browser closes.
//! Unlike Spring Session's, which read and wrote MongoDB on every request:
//!
//! - Every live session is kept in memory, loaded once at the start. A request never waits for MongoDB, and a forged cookie
//!   costs nothing. This needs the backend to run as one instance, which it already does for the beatmaps.
//! - A session is written when someone logs in and removed when they log out. Its expiry is written at most once a day, so a
//!   restart can take up to a day off a session that was in use; MongoDB removes expired ones with a TTL index.
//! - There is no session until someone starts logging in (Kotlin quirk 2). A login in progress is only kept in memory, at most
//!   [`MAX_LOGINS_IN_PROGRESS`] for 30 minutes each, so anybody starting logins can't fill MongoDB or the memory.
//!
//! Only the SHA-256 of a session id is stored and kept in memory, so neither gives anyone a session. The documents are in
//! `rustSessions`, apart from the Kotlin backend's `sessions`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use axum::extract::{Request, State};
use axum::http::header::COOKIE;
use axum::http::{HeaderMap, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use mongodb::bson::{DateTime, Document, doc};
use mongodb::options::IndexOptions;
use mongodb::{Collection, Database, IndexModel};
use sha2::{Digest, Sha256};

use super::user::lock;
use super::{Auth, CSRF_HEADER, Clock, SESSION_COOKIE};

/// The collection of the sessions, apart from the Kotlin backend's `sessions`
pub const COLLECTION: &str = "rustSessions";

/// How long someone stays logged in without using the planner (`LoginConfig.SESSION_SECONDS`)
pub const SESSION_LIFETIME: Duration = Duration::from_secs(60 * 60 * 24 * 30);

/// How long a login in progress is kept until it is finished (`LoginFlow.LOGIN_SECONDS`)
pub const LOGIN_LIFETIME: Duration = Duration::from_secs(30 * 60);

/// The expiry of a session in use is only written once it moved this much
pub const EXPIRY_WRITE_STEP: Duration = Duration::from_secs(60 * 60 * 24);

/// At most this many logins in progress are kept, the oldest go first. About 300 bytes each.
pub const MAX_LOGINS_IN_PROGRESS: usize = 10_000;

/// The session of a request, put in its extensions by [`middleware`] for the extractors of `extract.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CurrentSession {
    /// No cookie, or one of no session (anymore)
    None,
    /// Started logging in, but hasn't finished
    LoggingIn { key: SessionKey },
    LoggedIn {
        key: SessionKey,
        osu_id: String,
        username: String,
        csrf_token: String,
    },
}

impl CurrentSession {
    pub fn key(&self) -> Option<&SessionKey> {
        match self {
            CurrentSession::None => None,
            CurrentSession::LoggingIn { key } | CurrentSession::LoggedIn { key, .. } => Some(key),
        }
    }
}

/// The SHA-256 of a session id in hex: what is stored and kept, never the id itself.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionKey(String);

impl SessionKey {
    /// `None` for anything that can't be a session id of ours, which is then not looked up at all
    fn of(id: &str) -> Option<Self> {
        let valid = id.len() == ID_LENGTH
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        valid.then(|| Self::hash(id))
    }

    fn hash(id: &str) -> Self {
        let digest = Sha256::digest(id.as_bytes());
        Self(digest.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 32 random bytes in base64url without padding
const ID_LENGTH: usize = 43;

/// 32 bytes (256 bits) from a CSPRNG (`rand`'s `thread_rng`, seeded by the operating system), in base64url
pub(crate) fn random_secret() -> String {
    oauth2::CsrfToken::new_random_len(32).into_secret()
}

/// A login started at `/oauth2/authorization/osu`, until osu! sends the browser back
#[derive(Clone, Debug)]
pub struct LoginInProgress {
    pub state: String,
    pub pkce_verifier: String,
    /// Sent along again when asking osu! for the token
    pub redirect_uri: String,
    /// The page of the website to go back to
    pub return_to: String,
    expires_at: SystemTime,
}

impl LoginInProgress {
    pub fn new(
        state: String,
        pkce_verifier: String,
        redirect_uri: String,
        return_to: String,
    ) -> Self {
        Self {
            state,
            pkce_verifier,
            redirect_uri,
            return_to,
            expires_at: SystemTime::UNIX_EPOCH,
        }
    }
}

struct Session {
    osu_id: String,
    username: String,
    csrf_token: String,
    expires_at: SystemTime,
    /// What MongoDB has, to know when to write it again
    stored_expires_at: SystemTime,
}

#[derive(Default)]
struct Kept {
    sessions: HashMap<SessionKey, Session>,
    logins: HashMap<SessionKey, LoginInProgress>,
}

/// Every live session and login in progress.
pub struct Sessions {
    collection: Collection<Document>,
    clock: Clock,
    kept: Mutex<Kept>,
}

impl Sessions {
    /// Reads the sessions that haven't expired, and makes sure MongoDB removes the others.
    pub(crate) async fn load(db: &Database, clock: Clock) -> Result<Self, mongodb::error::Error> {
        let collection = db.collection::<Document>(COLLECTION);
        collection
            .create_index(
                IndexModel::builder()
                    .keys(doc! { "expiresAt": 1 })
                    .options(IndexOptions::builder().expire_after(Duration::ZERO).build())
                    .build(),
            )
            .await?;

        let now = clock.now();
        let mut kept = Kept::default();
        let mut cursor = collection
            .find(doc! { "expiresAt": { "$gt": DateTime::from_system_time(now) } })
            .await?;
        while cursor.advance().await? {
            let document = cursor.deserialize_current()?;
            match read_session(&document) {
                Some((key, session)) => {
                    kept.sessions.insert(key, session);
                }
                None => tracing::warn!("Skipping a session that can't be read"),
            }
        }
        tracing::info!("{} sessions loaded", kept.sessions.len());

        Ok(Self {
            collection,
            clock,
            kept: Mutex::new(kept),
        })
    }

    /// The session of a cookie. Using a session moves its expiry, which is written once it moved a day.
    pub fn find(&self, id: &str) -> CurrentSession {
        let Some(key) = SessionKey::of(id) else {
            return CurrentSession::None;
        };
        let now = self.clock.now();
        let mut kept = lock(&self.kept);

        if let Some(session) = kept.sessions.get_mut(&key) {
            if session.expires_at > now {
                session.expires_at = now + SESSION_LIFETIME;
                if session.expires_at >= session.stored_expires_at + EXPIRY_WRITE_STEP {
                    session.stored_expires_at = session.expires_at;
                    self.write_expiry(&key, session.expires_at);
                }
                return CurrentSession::LoggedIn {
                    key,
                    osu_id: session.osu_id.clone(),
                    username: session.username.clone(),
                    csrf_token: session.csrf_token.clone(),
                };
            }
            kept.sessions.remove(&key);
        }

        match kept.logins.get(&key) {
            Some(login) if login.expires_at > now => CurrentSession::LoggingIn { key },
            Some(_) => {
                kept.logins.remove(&key);
                CurrentSession::None
            }
            None => CurrentSession::None,
        }
    }

    fn write_expiry(&self, key: &SessionKey, expires_at: SystemTime) {
        let collection = self.collection.clone();
        let key = key.0.clone();
        tokio::spawn(async move {
            let update = doc! { "$set": { "expiresAt": DateTime::from_system_time(expires_at) } };
            if let Err(error) = collection.update_one(doc! { "_id": &key }, update).await {
                tracing::warn!("Can't move the expiry of a session: {error}");
            }
        });
    }

    /// Keeps a login in progress for the session the browser has, or for a new one. Gives the id of the new one, to set as
    /// the cookie.
    pub fn start_login(
        &self,
        current: &CurrentSession,
        mut login: LoginInProgress,
    ) -> Option<String> {
        let now = self.clock.now();
        login.expires_at = now + LOGIN_LIFETIME;
        let mut kept = lock(&self.kept);

        if kept.logins.len() >= MAX_LOGINS_IN_PROGRESS {
            kept.logins.retain(|_, login| login.expires_at > now);
        }
        if kept.logins.len() >= MAX_LOGINS_IN_PROGRESS {
            let oldest = kept
                .logins
                .iter()
                .min_by_key(|(_, login)| login.expires_at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                kept.logins.remove(&oldest);
            }
        }

        // Someone logged in, or logging in again, keeps their session until they finished logging in
        if let Some(key) = current.key() {
            kept.logins.insert(key.clone(), login);
            return None;
        }
        let id = random_secret();
        kept.logins.insert(SessionKey::hash(&id), login);
        Some(id)
    }

    /// The login in progress of a session, once and only with its state. Another state leaves it, like Spring does.
    pub fn take_login(&self, key: &SessionKey, state: &str) -> Option<LoginInProgress> {
        let now = self.clock.now();
        let mut kept = lock(&self.kept);
        let login = kept.logins.get(key)?;
        if login.expires_at <= now {
            kept.logins.remove(key);
            return None;
        }
        if !constant_eq(&login.state, state) {
            return None;
        }
        kept.logins.remove(key)
    }

    /// Logs someone in with a new session, ending the one the browser had (against session fixation). Gives the id of the
    /// new session, to set as the cookie.
    pub async fn log_in(
        &self,
        previous: Option<&SessionKey>,
        osu_id: &str,
        username: &str,
    ) -> Result<String, mongodb::error::Error> {
        let id = random_secret();
        let key = SessionKey::hash(&id);
        let now = self.clock.now();
        let session = Session {
            osu_id: osu_id.to_string(),
            username: username.to_string(),
            csrf_token: random_secret(),
            expires_at: now + SESSION_LIFETIME,
            stored_expires_at: now + SESSION_LIFETIME,
        };
        self.collection
            .insert_one(doc! {
                "_id": &key.0,
                "osuId": osu_id,
                "username": username,
                "csrfToken": &session.csrf_token,
                "createdAt": DateTime::from_system_time(now),
                "expiresAt": DateTime::from_system_time(session.expires_at),
            })
            .await?;

        {
            let mut kept = lock(&self.kept);
            kept.sessions.retain(|_, session| session.expires_at > now);
            kept.sessions.insert(key, session);
        }
        if let Some(previous) = previous {
            self.end(previous).await;
        }
        Ok(id)
    }

    /// Logs out: ends the session and any login in progress of it.
    pub async fn end(&self, key: &SessionKey) {
        let was_logged_in = {
            let mut kept = lock(&self.kept);
            kept.logins.remove(key);
            kept.sessions.remove(key).is_some()
        };
        if was_logged_in
            && let Err(error) = self.collection.delete_one(doc! { "_id": &key.0 }).await
        {
            tracing::warn!("Can't remove a session: {error}");
        }
    }

    /// How many sessions are logged in
    pub fn logged_in(&self) -> usize {
        lock(&self.kept).sessions.len()
    }

    /// How many logins are in progress
    pub fn logins_in_progress(&self) -> usize {
        lock(&self.kept).logins.len()
    }
}

fn read_session(document: &Document) -> Option<(SessionKey, Session)> {
    let expires_at = document.get_datetime("expiresAt").ok()?.to_system_time();
    Some((
        SessionKey(document.get_str("_id").ok()?.to_string()),
        Session {
            osu_id: document.get_str("osuId").ok()?.to_string(),
            username: document.get_str("username").ok()?.to_string(),
            csrf_token: document.get_str("csrfToken").ok()?.to_string(),
            expires_at,
            stored_expires_at: expires_at,
        },
    ))
}

/// Compares two secrets in a time that doesn't tell how much of them matched.
pub(crate) fn constant_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let difference = a
        .iter()
        .zip(b)
        .fold(0u8, |difference, (x, y)| difference | (x ^ y));
    std::hint::black_box(difference) == 0
}

/// The `Set-Cookie` of a session, as Spring Session's `DefaultCookieSerializer` wrote it: until the browser closes.
pub fn session_cookie(id: &str, secure: bool) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={id}; Path=/{secure}; HttpOnly; SameSite=Lax"
    ))
    .expect("a session id is a valid header value")
}

/// The `Set-Cookie` that removes the session cookie, as Spring Session's `DefaultCookieSerializer` wrote it
pub fn removed_session_cookie(secure: bool) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}=; Max-Age=0; Expires=Thu, 1 Jan 1970 00:00:00 GMT; Path=/{secure}; HttpOnly; SameSite=Lax"
    ))
    .expect("a valid header value")
}

/// Every `PLANNER_SESSION` cookie the browser sent, the first of a live session counts
fn session_cookies(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == SESSION_COOKIE).then_some(value)
        })
}

/// Methods that change nothing, which need no CSRF token (Spring's `DEFAULT_CSRF_MATCHER`)
fn is_safe(method: &Method) -> bool {
    matches!(
        *method,
        Method::GET | Method::HEAD | Method::TRACE | Method::OPTIONS
    )
}

/// Finds the session of the request and checks the CSRF token of a change, see the module's documentation.
pub async fn middleware(State(auth): State<Auth>, mut request: Request, next: Next) -> Response {
    let current = session_cookies(request.headers())
        .map(|id| auth.sessions().find(id))
        .find(|session| *session != CurrentSession::None)
        .unwrap_or(CurrentSession::None);

    // Without a session there is nothing to protect, which leaves answering 401 to the login check
    if !is_safe(request.method()) && current != CurrentSession::None {
        let sent = request
            .headers()
            .get(CSRF_HEADER)
            .and_then(|value| value.to_str().ok());
        let valid = match (&current, sent) {
            (CurrentSession::LoggedIn { csrf_token, .. }, Some(sent)) => {
                constant_eq(csrf_token, sent)
            }
            _ => false,
        };
        if !valid {
            // Someone logged in gets 403 like the other refusals of someone logged in, so the website reloads the session
            // and retries with the new token. Kotlin quirk 1 fixed: the Kotlin backend answered 401 with an empty body, so
            // the website thought the user had logged out (see tests/contract/intended.md). A browser that is still logging
            // in isn't logged in: 401.
            return match current {
                CurrentSession::LoggedIn { .. } => super::AuthError::Forbidden,
                _ => super::AuthError::NotLoggedIn,
            }
            .into_response();
        }
    }

    request.extensions_mut().insert(current);
    request.extensions_mut().insert(auth);
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ids_of_ours_are_looked_up() {
        let id = random_secret();
        assert_eq!(id.len(), ID_LENGTH);
        assert!(SessionKey::of(&id).is_some());
        assert!(SessionKey::of("made-up").is_none());
        assert!(SessionKey::of(&format!("{}=", &id[1..])).is_none());
        assert_ne!(SessionKey::of(&id).unwrap().as_str(), id);
    }

    #[test]
    fn compares_secrets() {
        assert!(constant_eq("abc", "abc"));
        assert!(!constant_eq("abc", "abd"));
        assert!(!constant_eq("abc", "abcd"));
    }

    #[test]
    fn cookies_like_spring_session() {
        assert_eq!(
            session_cookie("id", false),
            "PLANNER_SESSION=id; Path=/; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            session_cookie("id", true),
            "PLANNER_SESSION=id; Path=/; Secure; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            removed_session_cookie(false),
            "PLANNER_SESSION=; Max-Age=0; Expires=Thu, 1 Jan 1970 00:00:00 GMT; Path=/; HttpOnly; SameSite=Lax"
        );
    }
}
