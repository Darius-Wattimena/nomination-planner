//! Starts everything: reads the settings, connects to MongoDB and answers HTTP until stopped.

use std::process::ExitCode;
use std::sync::Arc;

use bnplanner::auth::{Auth, AuthSettings, InMemoryUsers};
use bnplanner::config::Config;
use bnplanner::discord::NoDiscord;
use bnplanner::osu::SystemClock;
use bnplanner::routes::{self, AppState};
use bnplanner::service::Services;
use bnplanner::{store, tasks};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    let config = match Config::from_environment() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    init_logging(&config);

    match run(config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(config: Config) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = store::connect(&config.mongodb).await?;
    // TODO(data layer): the users in MongoDB (UserDataSource) instead, until then nobody can log in
    let users = Arc::new(InMemoryUsers::default());
    let auth = Auth::new(AuthSettings::from_config(&config), &db, users).await?;

    // The background tasks of osu!, when any is turned on. Discord isn't wired up yet, so they send no messages.
    let background = if tasks::any_enabled(&config.osu) {
        let services =
            Services::load(&config, &db, Arc::new(NoDiscord), Arc::new(SystemClock)).await?;
        tasks::start(&config.osu, &services)
    } else {
        Vec::new()
    };

    let listener = TcpListener::bind(("0.0.0.0", config.server.port)).await?;
    tracing::info!("Listening on {}", listener.local_addr()?);

    axum::serve(listener, routes::router_with_auth(AppState { db }, auth))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    for task in background {
        task.abort();
    }
    tracing::info!("Stopped");
    Ok(())
}

/// Plain lines for CloudWatch: time, level, target and message, without colour codes. `RUST_LOG` wins over
/// `logging.level.root`.
fn init_logging(config: &Config) {
    let filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new(&config.logging.level.root))
        .unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(true)
        .init();
}

/// Ctrl+C everywhere, and SIGTERM on Linux, which Beanstalk sends to stop the process.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!("Can't listen for Ctrl+C: {error}");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!("Can't listen for SIGTERM: {error}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("Stopping, finishing the requests in progress");
}
