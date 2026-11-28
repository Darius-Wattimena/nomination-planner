use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use tokio::sync::Mutex;

use super::client::OsuClient;
use super::clock::Clock;

/// The planner's own token of osu!, for everything that runs without someone logged in
pub struct OsuService {
    client: Arc<OsuClient>,
    clock: Arc<dyn Clock>,
    /// The token and until when it is used
    client_token: Mutex<Option<(String, Timestamp)>>,
}

impl OsuService {
    /// How long before it expires a token is no longer used
    pub const RENEW_BEFORE: SignedDuration = SignedDuration::from_mins(5);

    pub fn new(client: Arc<OsuClient>, clock: Arc<dyn Clock>) -> Self {
        Self {
            client,
            clock,
            client_token: Mutex::new(None),
        }
    }

    pub fn client(&self) -> &Arc<OsuClient> {
        &self.client
    }

    /// Kept until shortly before it expires. `None` when osu! gave none, the next call asks again.
    pub async fn find_client_token(&self) -> Option<String> {
        // Held while asking osu!, so tasks asking at the same time wait for the one token instead of each asking for one
        let mut known = self.client_token.lock().await;

        if let Some((token, until)) = known.as_ref()
            && *until > self.clock.now()
        {
            return Some(token.clone());
        }

        let token = self.client.find_client_token().await?;
        let until =
            self.clock.now() + SignedDuration::from_secs(token.expires_in) - Self::RENEW_BEFORE;
        *known = Some((token.access_token.clone(), until));

        Some(token.access_token)
    }
}
