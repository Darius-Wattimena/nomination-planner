//! The backend of the osu! Nomination Planner, the Rust rewrite of `backend/`. See `docs/rust-rewrite.md`.

pub mod auth;
pub mod config;
pub mod discord;
pub mod model;
pub mod osu;
pub mod routes;
pub mod service;
pub mod store;
pub mod tasks;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;

use tokio::task::JoinHandle;

use crate::auth::{Auth, AuthSettings};
use crate::discord::presence::{Presence, PresenceSettings};
use crate::discord::{DiscordApi, DiscordClient, Interactions, NoDiscord, RestDiscordClient};
use crate::osu::{OsuClient, OsuSettings, SystemClock};
use crate::routes::admin::AdminState;
use crate::service::Services;
use crate::service::background::Background;
use crate::service::login_users::StoreLoginUsers;
use crate::service::reading::{Reading, ReadingOptions};
use crate::service::weekly_summary::WeeklySummaryService;
use crate::store::discord_listeners::DiscordListenerStore;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// The running application: the router that answers HTTP, and what tests reach into.
pub struct App {
    pub router: Router,
    pub reading: Arc<Reading>,
    /// The planner's services, sharing the same beatmaps and users in memory as the reading endpoints
    pub services: Arc<Services>,
    /// The developer tools, which tests can hold and wait for
    pub developer: routes::developer::DeveloperTools,
    /// Background work, which tests can wait for
    pub background: Background,
    /// The background tasks of osu! that are turned on, stopped when the server stops
    pub tasks: Vec<JoinHandle<()>>,
    /// Discord, when `discord.enabled`
    pub discord: Option<DiscordParts>,
}

/// What Discord runs on when it is turned on.
pub struct DiscordParts {
    /// Posts the planner's messages; shut it down after the server to post what is still queued
    pub sender: Arc<RestDiscordClient>,
    /// The channels following the planner, which the slash commands change
    pub listeners: Arc<DiscordListenerStore>,
    /// The gateway connection that shows the bot as online, when `discord.presence`
    pub presence: Option<Presence>,
}

impl App {
    /// Stops the background work after the server stopped: the osu! tasks, and posts the Discord messages still queued.
    pub async fn shutdown(self) {
        for task in self.tasks {
            task.abort();
        }
        if let Some(discord) = self.discord {
            if let Some(presence) = discord.presence {
                presence.shutdown().await;
            }
            discord.sender.shutdown().await;
        }
    }
}

/// What only tests change. Never set from the configuration.
#[derive(Clone, Default)]
pub struct TestHooks {
    /// How often the ranked feed may be put together again while ranked beatmaps change, instead of 30 seconds.
    /// `Some(Duration::ZERO)` keeps it always current, as the replay of `contract/` needs.
    pub ranked_rebuild_every: Option<Duration>,
    /// Sends the planner's messages here instead of to Discord (or nowhere), like Kotlin's `RecordingDiscord`. Without
    /// `discord.enabled` the interactions endpoint stays off.
    pub discord: Option<Arc<dyn DiscordClient>>,
    /// Calls this address instead of Discord's API, like a fake Discord.
    pub discord_api_url: Option<String>,
    /// With `discord_api_url`, also shows the bot as online on the gateway that fake Discord's `GET /gateway/bot` names.
    /// Off otherwise, so a fake Discord only gets the calls its test is about.
    pub presence: bool,
}

impl std::fmt::Debug for TestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestHooks")
            .field("ranked_rebuild_every", &self.ranked_rebuild_every)
            .field("discord", &self.discord.is_some())
            .field("discord_api_url", &self.discord_api_url)
            .field("presence", &self.presence)
            .finish()
    }
}

/// The whole application as configured: connects to MongoDB, loads the beatmaps and users, and gives the router that
/// answers HTTP.
pub async fn app(config: &config::Config) -> Result<Router, Error> {
    Ok(build(config, TestHooks::default()).await?.router)
}

/// [`app`], with what tests reach into and their hooks
pub async fn build(config: &config::Config, hooks: TestHooks) -> Result<App, Error> {
    let db = store::connect(&config.mongodb).await?;

    let mut osu_settings = OsuSettings::from_config(&config.osu);
    osu_settings.base_url = config.osu.base_url.trim_end_matches('/').to_owned();
    let clock = Arc::new(SystemClock);
    let osu = Arc::new(OsuClient::with_clock(osu_settings, clock.clone()));
    // Discord: the messages posted with the bot token from the channels of the `discord` collection, and the slash
    // commands Discord sends to the interactions endpoint. As in Kotlin, nothing of it when `discord.enabled` is false.
    let discord = if config.discord.enabled {
        let public_key = discord::interactions::parse_public_key(&config.discord.public_key)?;
        let api = match &hooks.discord_api_url {
            Some(url) => DiscordApi::with_base_url(&config.discord.token, url),
            None => DiscordApi::new(&config.discord.token),
        };
        let listeners = Arc::new(DiscordListenerStore::load(&db).await?);
        // The gamemode emojis of this bot, or the gamemodes in text without them; never stops the backend from starting
        let icons = discord::emojis::lookup(&api).await;
        let sender = Arc::new(RestDiscordClient::start(
            api.clone(),
            listeners.clone(),
            icons,
        ));
        // Only shows the bot as online, in the background: whatever happens to it, the planner and the interactions
        // endpoint carry on
        let presence_on =
            config.discord.presence && (hooks.discord_api_url.is_none() || hooks.presence);
        let presence = presence_on.then(|| {
            Presence::start(
                api.clone(),
                &config.discord.token,
                PresenceSettings::default(),
            )
        });
        let interactions = Interactions::new(listeners.clone(), public_key, api);
        Some((
            DiscordParts {
                sender,
                listeners,
                presence,
            },
            interactions,
        ))
    } else {
        None
    };
    let discord_client: Arc<dyn DiscordClient> = match (&hooks.discord, &discord) {
        (Some(client), _) => client.clone(),
        (None, Some((parts, _))) => parts.sender.clone(),
        (None, None) => Arc::new(NoDiscord),
    };
    // One copy of the beatmaps and users in memory, shared by the services, the reading endpoints and the login.
    let services = Arc::new(Services::with_osu(&db, osu, discord_client, clock).await?);

    let login_users = Arc::new(StoreLoginUsers::new(
        services.user_service.clone(),
        services.discord.clone(),
    ));
    let auth = Auth::new(AuthSettings::from_config(config), &db, login_users).await?;

    let mut options = ReadingOptions::new(Duration::from_millis(config.planner.wait_millis));
    if let Some(every) = hooks.ranked_rebuild_every {
        options.ranked_rebuild_every = every;
    }
    let reading = Arc::new(Reading::new(
        services.beatmaps.clone(),
        services.users.clone(),
        services.events.clone(),
        options,
    ));

    let mut tasks = if tasks::any_enabled(&config.osu) {
        tasks::start(&config.osu, &services)
    } else {
        Vec::new()
    };
    let summary = Arc::new(WeeklySummaryService::from_services(&services));
    tasks.extend(tasks::weekly_summary::start(
        &config.discord.weekly_summary,
        summary.clone(),
        services.clock.clone(),
    )?);

    let admin = AdminState::new(&services, summary);
    let developer = routes::developer::DeveloperTools::new(&services, &db, &config.osu).await?;
    let router = routes::router_with_auth(
        routes::AppState { db },
        auth,
        reading.clone(),
        &services,
        admin,
        developer.clone(),
    );
    // Outside the login, CORS and the planner's headers: Discord signs its calls instead
    let (router, discord) = match discord {
        Some((parts, interactions)) => (
            router.merge(discord::interactions::router(interactions)),
            Some(parts),
        ),
        None => (router, None),
    };
    Ok(App {
        router,
        reading,
        services,
        developer,
        background: Background::default(),
        tasks,
        discord,
    })
}
