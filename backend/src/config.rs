//! The settings, with the keys and defaults of the Kotlin backend's `application.yml` (listed in `README.md`).
//!
//! They are read in this order, each overriding the one before:
//!
//! 1. the defaults below,
//! 2. a config file: the one `BNPLANNER_CONFIG` names, else `application.yml` in the working directory when there is one,
//! 3. `/etc/bnplanner/secrets.yml` when it's there, written by the Beanstalk hook (`.platform/hooks/prebuild/02_secrets.sh`),
//! 4. environment variables,
//! 5. `PORT`, the port Beanstalk's Amazon Linux platforms proxy nginx to, over `server.port` from anywhere else.
//!
//! Keys are matched like Spring's relaxed binding, so the Beanstalk settings and secrets work as they are: `osu.clientId`,
//! `osu.client-id` and `OSU_CLIENTID` are the same key, and a file may nest keys or write them with dots (`mongodb.password`).
//! Unknown keys are left alone, as Spring does.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where the passwords are on AWS, written by `.platform/hooks/prebuild/02_secrets.sh`.
pub const SECRETS_FILE: &str = "/etc/bnplanner/secrets.yml";

/// The environment variable naming the config file, instead of `application.yml` in the working directory.
pub const CONFIG_FILE_VARIABLE: &str = "BNPLANNER_CONFIG";

/// The port Beanstalk's Amazon Linux platforms (other than Tomcat) have nginx proxy to, 5000 unless set. `server.port` is
/// the fallback when it isn't there.
pub const PORT_VARIABLE: &str = "PORT";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub logging: Logging,
    pub mongodb: Mongo,
    pub osu: Osu,
    pub login: Login,
    pub beatmaps: Beatmaps,
    pub planner: Planner,
    pub cors: Cors,
    pub discord: Discord,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Server {
    pub port: u16,
}

impl Default for Server {
    fn default() -> Self {
        Self { port: 8080 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Logging {
    pub level: LoggingLevel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct LoggingLevel {
    /// Like Spring's `logging.level.root`. `RUST_LOG` takes its place when it's set.
    pub root: String,
}

impl Default for LoggingLevel {
    fn default() -> Self {
        Self {
            root: "info".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Mongo {
    pub host: String,
    /// Not used with a username and password, which connect through the srv record of the host instead
    pub port: u16,
    /// With a username and password, the database that user is defined in
    pub auth_db: String,
    pub username: String,
    pub password: String,
    pub db: String,
}

impl Default for Mongo {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 27017,
            auth_db: "admin".into(),
            username: String::new(),
            password: String::new(),
            db: "bnplanner".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Osu {
    /// Where osu! is, `osu.baseUrl` of the Kotlin backend. A test points it at a fake osu!.
    pub base_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// Empty for /login/oauth2/code/osu on the address the backend is reached on
    pub redirect_uri: String,
    pub min_request_interval_millis: u64,
    pub background_sync: BackgroundSync,
    pub follow_events: FollowEvents,
    pub follow_groups: FollowGroups,
    pub history_import: HistoryImport,
}

impl Default for Osu {
    fn default() -> Self {
        Self {
            base_url: "https://osu.ppy.sh".into(),
            client_id: String::new(),
            client_secret: String::new(),
            redirect_uri: String::new(),
            min_request_interval_millis: 250,
            background_sync: BackgroundSync::default(),
            follow_events: FollowEvents::default(),
            follow_groups: FollowGroups::default(),
            history_import: HistoryImport::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct BackgroundSync {
    pub enabled: bool,
    pub per_minute: u32,
}

impl Default for BackgroundSync {
    fn default() -> Self {
        Self {
            enabled: false,
            per_minute: 6,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct FollowEvents {
    pub enabled: bool,
    pub every_seconds: u64,
    pub import_missing: bool,
}

impl Default for FollowEvents {
    fn default() -> Self {
        Self {
            enabled: false,
            every_seconds: 60,
            import_missing: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct FollowGroups {
    pub enabled: bool,
    pub every_seconds: u64,
}

impl Default for FollowGroups {
    fn default() -> Self {
        Self {
            enabled: false,
            every_seconds: 600,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct HistoryImport {
    pub per_minute: u32,
}

impl Default for HistoryImport {
    fn default() -> Self {
        Self { per_minute: 60 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Login {
    pub website_url: String,
    pub secure_cookie: bool,
}

impl Default for Login {
    fn default() -> Self {
        Self {
            website_url: "http://localhost:3000".into(),
            secure_cookie: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Beatmaps {
    pub keep_old: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Planner {
    pub wait_millis: u64,
    /// Comma separated osu! ids
    pub developers: String,
}

impl Default for Planner {
    fn default() -> Self {
        Self {
            wait_millis: 25000,
            developers: "2369776".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Cors {
    pub uris: String,
    pub methods: String,
    pub headers: String,
}

impl Default for Cors {
    fn default() -> Self {
        Self {
            uris: "http://localhost:3000,http://localhost:8080".into(),
            methods: "GET,POST,PUT,OPTIONS,DELETE,PATCH".into(),
            headers: "origin,content-type,accept,x-requested-with,x-csrf-token".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Discord {
    pub enabled: bool,
    pub token: String,
    /// The application's public key from Discord's developer portal, to check the slash commands Discord sends
    pub public_key: String,
    /// Shows the bot as online with a gateway connection that does nothing else (`discord/presence.rs`), when `enabled`
    pub presence: bool,
    pub weekly_summary: WeeklySummary,
}

impl Default for Discord {
    fn default() -> Self {
        Self {
            enabled: false,
            token: String::new(),
            public_key: String::new(),
            presence: true,
            weekly_summary: WeeklySummary::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct WeeklySummary {
    pub enabled: bool,
    /// In UTC, with seconds, like Spring's cron
    pub cron: String,
}

impl Default for WeeklySummary {
    fn default() -> Self {
        Self {
            enabled: false,
            cron: "0 0 9 * * MON".into(),
        }
    }
}

/// Where the settings come from, apart from the defaults.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    /// Files read in order, each overriding the one before. A missing file is skipped.
    pub files: Vec<PathBuf>,
    /// Environment variables, overriding the files.
    pub env: Vec<(String, String)>,
}

impl Sources {
    /// The config file, the secrets and the environment of this process.
    pub fn from_environment() -> Self {
        let env: Vec<(String, String)> = std::env::vars().collect();
        let file = env
            .iter()
            .find(|(name, _)| name == CONFIG_FILE_VARIABLE)
            .map(|(_, path)| PathBuf::from(path))
            .unwrap_or_else(|| PathBuf::from("application.yml"));
        Self {
            files: vec![file, PathBuf::from(SECRETS_FILE)],
            env,
        }
    }
}

#[derive(Debug)]
pub struct ConfigError(String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Reads the settings of this process, see the module's documentation.
    pub fn from_environment() -> Result<Self, ConfigError> {
        Self::load(&Sources::from_environment())
    }

    /// The defaults, overridden by the files and then the environment variables of `sources`.
    pub fn load(sources: &Sources) -> Result<Self, ConfigError> {
        let mut values = BTreeMap::new();
        flatten_json(
            "",
            serde_json::to_value(Config::default()).expect("the defaults serialize"),
            &mut values,
        );
        // The relaxed form of each key, to find the key a file or variable means
        let keys: BTreeMap<String, String> = values
            .keys()
            .map(|key| (relaxed(key), key.clone()))
            .collect();

        for path in &sources.files {
            let Some(text) = read_optional(path)? else {
                continue;
            };
            let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).map_err(|error| {
                ConfigError(format!("{} is not valid YAML: {error}", path.display()))
            })?;
            let mut entries = Vec::new();
            flatten_yaml("", yaml, &mut entries);
            for (name, value) in entries {
                if let Some(key) = keys.get(&relaxed(&name)) {
                    let source = format!("{name} in {}", path.display());
                    let value = convert(&values[key], value, &source)?;
                    values.insert(key.clone(), value);
                }
            }
        }

        for (name, value) in &sources.env {
            if let Some(key) = keys.get(&relaxed_variable(name)) {
                let source = format!("the environment variable {name}");
                let value = convert(
                    &values[key],
                    serde_yaml_ng::Value::String(value.clone()),
                    &source,
                )?;
                values.insert(key.clone(), value);
            }
        }

        if let Some((name, value)) = sources.env.iter().find(|(name, _)| name == PORT_VARIABLE) {
            let source = format!("the environment variable {name}");
            let value = convert(
                &values["server.port"],
                serde_yaml_ng::Value::String(value.clone()),
                &source,
            )?;
            values.insert("server.port".to_string(), value);
        }

        let mut nested = Map::new();
        for (key, value) in values {
            insert_nested(&mut nested, &key, value);
        }
        serde_json::from_value(Value::Object(nested))
            .map_err(|error| ConfigError(format!("Invalid settings: {error}")))
    }
}

fn read_optional(path: &Path) -> Result<Option<String>, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ConfigError(format!(
            "Can't read {}: {error}",
            path.display()
        ))),
    }
}

/// A key as Spring's relaxed binding compares it: lower case, without dashes or underscores within each part.
fn relaxed(key: &str) -> String {
    key.split('.')
        .map(|part| {
            part.chars()
                .filter(|c| *c != '-' && *c != '_')
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// An environment variable as a key: `MONGODB_AUTHDB` is `mongodb.authdb`. A name with dots, as Beanstalk settings have, is
/// read as a key.
fn relaxed_variable(name: &str) -> String {
    if name.contains('.') {
        relaxed(name)
    } else {
        relaxed(&name.replace('_', "."))
    }
}

fn flatten_json(prefix: &str, value: Value, into: &mut BTreeMap<String, Value>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                flatten_json(&join(prefix, &key), value, into);
            }
        }
        leaf => {
            into.insert(prefix.to_string(), leaf);
        }
    }
}

fn flatten_yaml(
    prefix: &str,
    value: serde_yaml_ng::Value,
    into: &mut Vec<(String, serde_yaml_ng::Value)>,
) {
    match value {
        serde_yaml_ng::Value::Mapping(map) => {
            for (key, value) in map {
                let key = match key {
                    serde_yaml_ng::Value::String(key) => key,
                    serde_yaml_ng::Value::Number(key) => key.to_string(),
                    serde_yaml_ng::Value::Bool(key) => key.to_string(),
                    _ => continue,
                };
                flatten_yaml(&join(prefix, &key), value, into);
            }
        }
        serde_yaml_ng::Value::Tagged(tagged) => flatten_yaml(prefix, tagged.value, into),
        leaf => into.push((prefix.to_string(), leaf)),
    }
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{prefix}.{key}")
    }
}

fn insert_nested(map: &mut Map<String, Value>, key: &str, value: Value) {
    match key.split_once('.') {
        None => {
            map.insert(key.to_string(), value);
        }
        Some((first, rest)) => {
            let child = map
                .entry(first.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(child) = child {
                insert_nested(child, rest, value);
            }
        }
    }
}

/// Turns a value from a file or the environment into the type of the default, so `"true"` can turn something on and a
/// number can be a password.
fn convert(
    default: &Value,
    value: serde_yaml_ng::Value,
    source: &str,
) -> Result<Value, ConfigError> {
    use serde_yaml_ng::Value as Yaml;

    let text = match &value {
        Yaml::String(text) => Some(text.trim().to_string()),
        Yaml::Number(number) => Some(number.to_string()),
        Yaml::Bool(boolean) => Some(boolean.to_string()),
        Yaml::Null => Some(String::new()),
        _ => None,
    };
    let invalid = |expected: &str| ConfigError(format!("{source} should be {expected}"));

    match default {
        Value::String(_) => match value {
            // Strings are kept as they are, only other values are written as text
            Yaml::String(text) => Ok(Value::String(text)),
            _ => text.map(Value::String).ok_or_else(|| invalid("text")),
        },
        Value::Bool(_) => match text.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("true") => Ok(Value::Bool(true)),
            Some("false") => Ok(Value::Bool(false)),
            _ => Err(invalid("true or false")),
        },
        Value::Number(_) => text
            .and_then(|text| text.parse::<u64>().ok())
            .map(|number| Value::Number(number.into()))
            .ok_or_else(|| invalid("a whole number")),
        _ => unreachable!("the defaults are text, numbers and switches"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaxed_keys_match_like_spring() {
        assert_eq!(relaxed("osu.client-id"), relaxed("osu.clientId"));
        assert_eq!(relaxed("osu.client-id"), relaxed_variable("OSU_CLIENTID"));
        assert_eq!(relaxed("osu.client-id"), relaxed_variable("osu.clientId"));
        assert_eq!(
            relaxed("mongodb.auth-db"),
            relaxed_variable("MONGODB_AUTHDB")
        );
        assert_ne!(relaxed("osu.client-id"), relaxed_variable("OSU_CLIENT_ID"));
    }
}
