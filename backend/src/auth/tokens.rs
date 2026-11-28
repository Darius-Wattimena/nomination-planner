//! The osu! tokens of everyone who logged in, so their actions ask osu! with their own token (`OsuLoginStore`, `OsuTokens`).
//!
//! One set per user, shared by all their devices, in the Kotlin backend's `osuLogins` documents, so switching back and forth
//! keeps them. A token is renewed with osu! a minute before it expires; osu! replaces the refresh token when it is used, so
//! only one request of a user renews at a time.

use std::time::{Duration, SystemTime};

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use mongodb::bson::{Bson, DateTime, Document, doc};
use mongodb::options::ReplaceOptions;
use mongodb::{Collection, Database};
use oauth2::TokenResponse;
use oauth2::basic::BasicTokenResponse;
use tokio::sync::Mutex;

use super::extract::problem;
use super::oauth::{OsuOAuth, RefreshError};

/// The collection of the Kotlin backend's `OsuLoginStore`
pub const COLLECTION: &str = "osuLogins";

/// Renewed this long before it expires, like Spring's `RefreshTokenOAuth2AuthorizedClientProvider`
const CLOCK_SKEW: Duration = Duration::from_secs(60);

/// Locks shared by users, as the Kotlin backend has
const LOCKS: usize = 64;

/// No token of osu! for the user right now
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    /// osu! no longer accepts the login, or there is no token: they have to log in again (`LoginExpiredException`)
    Expired,
    /// osu! couldn't renew the token for another reason (`OsuUnavailableException`)
    Unavailable(String),
}

impl IntoResponse for TokenError {
    /// As `DefaultExceptionHandler` answers. The session of an expired login is already ended by [`super::Login`].
    fn into_response(self) -> Response {
        match self {
            TokenError::Expired => problem(StatusCode::UNAUTHORIZED, "Please log in again"),
            TokenError::Unavailable(reason) => {
                tracing::warn!("osu! is unavailable: {reason}");
                problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "osu! can't be reached right now. Try again in a moment.",
                )
            }
        }
    }
}

/// A stored token
#[derive(Debug, Clone, PartialEq)]
struct Stored {
    access_token: String,
    expires_at: SystemTime,
    scopes: Vec<String>,
    refresh_token: Option<String>,
}

pub struct OsuTokens {
    collection: Collection<Document>,
    osu: OsuOAuth,
    locks: Vec<Mutex<()>>,
}

impl OsuTokens {
    pub(crate) fn new(db: &Database, osu: OsuOAuth) -> Self {
        Self {
            collection: db.collection(COLLECTION),
            osu,
            locks: (0..LOCKS).map(|_| Mutex::new(())).collect(),
        }
    }

    /// Keeps the tokens osu! gave when someone logged in, replacing the ones of their other devices
    pub async fn save_login(
        &self,
        osu_id: &str,
        token: &BasicTokenResponse,
    ) -> Result<(), mongodb::error::Error> {
        self.save(osu_id, token, None, Vec::new()).await
    }

    async fn save(
        &self,
        osu_id: &str,
        token: &BasicTokenResponse,
        previous_refresh_token: Option<String>,
        previous_scopes: Vec<String>,
    ) -> Result<(), mongodb::error::Error> {
        let issued_at = SystemTime::now();
        // Spring takes a second when osu! doesn't tell
        let expires_at = issued_at + token.expires_in().unwrap_or(Duration::from_secs(1));
        // osu! doesn't tell which scopes it gave
        let mut scopes = token
            .scopes()
            .map(|scopes| scopes.iter().map(|scope| scope.to_string()).collect())
            .unwrap_or(previous_scopes);
        scopes.sort();
        let refresh_token = token
            .refresh_token()
            .map(|token| token.secret().clone())
            .or(previous_refresh_token);

        let document = doc! {
            "_id": osu_id,
            "accessToken": token.access_token().secret(),
            "issuedAt": DateTime::from_system_time(issued_at),
            "expiresAt": DateTime::from_system_time(expires_at),
            "scopes": scopes,
            "refreshToken": refresh_token.map_or(Bson::Null, Bson::String),
        };
        self.collection
            .replace_one(doc! { "_id": osu_id }, document)
            .with_options(ReplaceOptions::builder().upsert(true).build())
            .await?;
        Ok(())
    }

    /// The osu! token of someone who logged in, renewed with osu! once it is about to expire.
    pub async fn find(&self, osu_id: &str) -> Result<String, TokenError> {
        let _renewing = self.locks[lock_index(osu_id)].lock().await;

        let stored = self.load(osu_id).await?.ok_or(TokenError::Expired)?;
        let expired = SystemTime::now() + CLOCK_SKEW >= stored.expires_at;
        let Some(refresh_token) = stored.refresh_token.clone().filter(|_| expired) else {
            // Spring hands out an expired token without a refresh token as well, osu! then refuses it
            return Ok(stored.access_token);
        };

        match self.osu.refresh(&refresh_token).await {
            Ok(token) => {
                if let Err(error) = self
                    .save(osu_id, &token, Some(refresh_token), stored.scopes)
                    .await
                {
                    // osu! replaced the refresh token, so the next renewal will be refused
                    tracing::error!("Can't keep the renewed osu! token of {osu_id}: {error}");
                }
                Ok(token.access_token().secret().clone())
            }
            Err(RefreshError::Refused) => {
                if let Err(error) = self.remove(osu_id).await {
                    tracing::warn!("Can't remove the refused osu! token of {osu_id}: {error}");
                }
                Err(TokenError::Expired)
            }
            Err(RefreshError::Unavailable(reason)) => Err(TokenError::Unavailable(reason)),
        }
    }

    async fn load(&self, osu_id: &str) -> Result<Option<Stored>, TokenError> {
        let document = self
            .collection
            .find_one(doc! { "_id": osu_id })
            .await
            .map_err(|error| TokenError::Unavailable(format!("MongoDB: {error}")))?;
        Ok(document.and_then(|document| read(&document)))
    }

    /// Forgets the tokens of someone, for when osu! refused them
    pub async fn remove(&self, osu_id: &str) -> Result<(), mongodb::error::Error> {
        self.collection.delete_one(doc! { "_id": osu_id }).await?;
        Ok(())
    }
}

fn read(document: &Document) -> Option<Stored> {
    Some(Stored {
        access_token: document.get_str("accessToken").ok()?.to_string(),
        expires_at: document.get_datetime("expiresAt").ok()?.to_system_time(),
        scopes: document
            .get_array("scopes")
            .map(|scopes| {
                scopes
                    .iter()
                    .filter_map(Bson::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        refresh_token: document.get_str("refreshToken").ok().map(str::to_string),
    })
}

fn lock_index(osu_id: &str) -> usize {
    // FNV-1a, any spread will do
    let hash = osu_id.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    (hash % LOCKS as u64) as usize
}
