//! MongoDB documents, the in-memory caches and the change log.

use mongodb::options::{ClientOptions, Credential};
use mongodb::{Client, Database};

use crate::config::Mongo;

/// The planner's database, connected as the Kotlin backend's `DatabaseConfig` does: through the srv record of the host with a
/// username and password, else straight to the host and port without logging in.
///
/// Nothing is sent to MongoDB yet, so this succeeds while MongoDB is down; the health check tells when it can't be reached.
pub async fn connect(config: &Mongo) -> Result<Database, Box<dyn std::error::Error + Send + Sync>> {
    let has_credentials = !config.username.trim().is_empty();
    if has_credentials == config.password.trim().is_empty() {
        return Err("Set both mongodb.username and mongodb.password to log in to MongoDB, or neither to connect without logging in".into());
    }

    let mut options = if has_credentials {
        let mut options = ClientOptions::parse(format!("mongodb+srv://{}", config.host)).await?;
        options.credential = Some(
            Credential::builder()
                .username(config.username.clone())
                .password(config.password.clone())
                .source(config.auth_db.clone())
                .build(),
        );
        options
    } else {
        ClientOptions::parse(format!("mongodb://{}:{}", config.host, config.port)).await?
    };
    options.app_name = Some("bnplanner".into());

    Ok(Client::with_options(options)?.database(&config.db))
}
