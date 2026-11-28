//! What logging in needs of the planner's users: [`StoreLoginUsers`], on the [`UserService`].

use std::sync::Arc;

use crate::auth::{BoxFuture, LoginReport, LoginUsers};
use crate::discord::{DiscordClient, EmbedColor, EmbedFooter, EmbedThumbnail};
use crate::model::{Id, User};
use crate::osu::OsuWait;
use crate::service::UserService;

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

/// The message to the developer about a login, `AuthService.logLogin`
pub fn login_message(report: LoginReport<'_>) -> (String, EmbedColor, Option<&User>) {
    match report {
        LoginReport::LoggedIn(user) => (
            format!("{LOGIN_ICON} **LOGIN:** {} logged in", user.username),
            EmbedColor::Green,
            Some(user),
        ),
        LoginReport::Failed(reason) => (
            format!(
                "{LOGIN_FAILED_ICON} **ERROR:** Unexpected error occurred while logging in\n{reason}"
            ),
            EmbedColor::Red,
            None,
        ),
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
        let (description, color, user) = login_message(report);
        let avatar = user.map(|it| format!("https://a.ppy.sh/{}", it.osu_id));
        let footer = match (user, &avatar) {
            (Some(user), Some(avatar)) => EmbedFooter::with_icon(user.username.to_string(), avatar),
            _ => EmbedFooter::new(""),
        };
        self.discord.send(
            &description,
            color,
            EmbedThumbnail::new(avatar.clone().unwrap_or_default()),
            footer,
            true,
            &[],
        );
        Box::pin(async {})
    }
}
