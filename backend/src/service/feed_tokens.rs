//! What someone already received of a feed, so it only has to send what changed since: the Kotlin `FeedTokens`.

use std::sync::Arc;

use crate::store::{BeatmapStore, UserStore};

/// Tokens look like `<run>/<beatmap version>/<user version>[/<content>]`. They mean nothing to the website, so their format
/// may change; a token of another run, also of the Kotlin backend, leads to everything being sent again.
pub struct FeedTokens {
    /// Versions start over when the backend does, so nobody can continue on those of an earlier run
    run: String,
    beatmaps: Arc<BeatmapStore>,
    users: Arc<UserStore>,
}

/// The versions of the beatmaps and users someone has
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Versions {
    pub beatmaps: u64,
    pub users: u64,
}

impl FeedTokens {
    pub fn new(beatmaps: Arc<BeatmapStore>, users: Arc<UserStore>) -> Self {
        Self {
            // Random, without a "/"
            run: oauth2::CsrfToken::new_random_len(12).into_secret(),
            beatmaps,
            users,
        }
    }

    /// Has to be created before anything is read, so what changes meanwhile is part of the next update as well.
    ///
    /// `content` describes everything someone has after this update, which still tells whether they are up to date after a
    /// restart of the backend, when the versions start over.
    pub fn create(&self, content: Option<&str>) -> String {
        let mut token = format!(
            "{}/{}/{}",
            self.run,
            self.beatmaps.changes().version(),
            self.users.changes().version()
        );
        if let Some(content) = content {
            token.push('/');
            token.push_str(content);
        }
        token
    }

    /// What a token says someone has, of any run of the backend
    pub fn content_of(token: Option<&str>) -> Option<&str> {
        token?.split('/').nth(3)
    }

    /// `None` when everything has to be sent
    pub fn parse(&self, token: Option<&str>) -> Option<Versions> {
        let parts: Vec<&str> = token?.split('/').collect();
        if !(3..=4).contains(&parts.len()) || parts[0] != self.run {
            return None;
        }
        Some(Versions {
            beatmaps: parts[1].parse().ok()?,
            users: parts[2].parse().ok()?,
        })
    }
}
