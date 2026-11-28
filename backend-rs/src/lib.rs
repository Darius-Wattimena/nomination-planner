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
use crate::discord::NoDiscord;
use crate::osu::{OsuClient, OsuSettings, SystemClock};
use crate::routes::admin::AdminState;
use crate::service::Services;
use crate::service::background::Background;
use crate::service::login_users::StoreLoginUsers;
use crate::service::reading::{Reading, ReadingOptions};
use crate::service::weekly_summary::WeeklySummaryService;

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
}

/// What only tests change. Never set from the configuration.
#[derive(Clone, Debug, Default)]
pub struct TestHooks {
    /// How often the ranked feed may be put together again while ranked beatmaps change, instead of 30 seconds.
    /// `Some(Duration::ZERO)` keeps it always current, as the replay of `contract/` needs.
    pub ranked_rebuild_every: Option<Duration>,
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
    // One copy of the beatmaps and users in memory, shared by the services, the reading endpoints and the login.
    // TODO(phase 6): the Discord client instead of NoDiscord once Discord is connected
    let services = Arc::new(Services::with_osu(&db, osu, Arc::new(NoDiscord), clock).await?);

    // TODO(phase 5): the UserService instead of the minimal lookup of phase 2
    let login_users = Arc::new(StoreLoginUsers::new(
        services.users.clone(),
        services.osu_client.clone(),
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
        admin,
        developer.clone(),
    );
    Ok(App {
        router,
        reading,
        services,
        developer,
        background: Background::default(),
        tasks,
    })
}
