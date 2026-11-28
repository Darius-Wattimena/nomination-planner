//! What logging in needs of the planner's users: [`StoreLoginUsers`], on the [`UserService`].

use std::sync::Arc;

use crate::auth::{BoxFuture, LoginReport, LoginUsers};
use crate::discord::{DiscordClient, Embed, EmbedColor, EmbedFooter, EmbedThumbnail};
use crate::model::{Id, User};
use crate::osu::OsuWait;
use crate::service::UserService;
use crate::service::text::{footer_of, short_text};

pub const LOGIN_ICON: &str = "📗";
pub const LOGIN_FAILED_ICON: &str = "📕";

/// Logging in with the users the planner keeps, asking osu! about whoever logs in with their own token, and telling the
/// developer on Discord who logged in (`AuthService.logLogin`).
pub struct StoreLoginUsers {
    users: Arc<UserService>,
    discord: Arc<dyn DiscordClient>,
}

impl StoreLoginUsers {
    pub fn new(users: Arc<UserService>, discord: Arc<dyn DiscordClient>) -> Self {
        Self { users, discord }
    }
}

/// The message to the developer about a login, by whoever logged in
pub fn login_message(report: LoginReport<'_>) -> Embed {
    match report {
        LoginReport::LoggedIn(user) => Embed::new(EmbedColor::Green)
            .lines([format!("{LOGIN_ICON} Logged in")])
            .thumbnail(EmbedThumbnail::avatar(&user.osu_id))
            .footer(footer_of(Some(user))),
        LoginReport::Failed(reason) => Embed::new(EmbedColor::Red)
            .footer(EmbedFooter::planner())
            .lines([format!(
                "{LOGIN_FAILED_ICON} Logging in failed: {}",
                short_text(reason)
            )]),
    }
}

impl LoginUsers for StoreLoginUsers {
    fn find_user<'a>(&'a self, osu_id: &'a str) -> BoxFuture<'a, Option<Arc<User>>> {
        let user = self.users.store().find_user(&Id::from(osu_id));
        Box::pin(async move { user })
    }

    /// `forceFindUserById(token, osuId, logEventToDiscord = false, wait = REQUEST)`
    fn save_from_osu<'a>(
        &'a self,
        access_token: &'a str,
        osu_id: &'a str,
    ) -> BoxFuture<'a, Option<Arc<User>>> {
        Box::pin(async move {
            let found = self
                .users
                .force_find_user_by_id(access_token, &Id::from(osu_id), false, OsuWait::Request)
                .await;
            match found {
                Ok(user) => user,
                Err(error) => {
                    tracing::error!("Unable to save user (osuId = {osu_id}): {error}");
                    None
                }
            }
        })
    }

    fn report_login<'a>(&'a self, report: LoginReport<'a>) -> BoxFuture<'a, ()> {
        match report {
            LoginReport::LoggedIn(user) => tracing::info!("{} logged in", user.username),
            LoginReport::Failed(reason) => tracing::warn!("Logging in failed: {reason}"),
        }
        self.discord.send_embed(login_message(report), true, &[]);
        Box::pin(async {})
    }
}
