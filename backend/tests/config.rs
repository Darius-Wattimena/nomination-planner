//! The settings: the defaults of `application.yml`, overridden by files and then by environment variables.

use std::path::PathBuf;

use bnplanner::config::{Config, Sources};

fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// A file in the temporary directory, removed when this goes out of scope.
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str, text: &str) -> Self {
        let path = std::env::temp_dir().join(format!("bnplanner-{}-{name}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        Self(path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn defaults_are_those_of_application_yml() {
    let config = Config::load(&Sources::default()).unwrap();

    assert_eq!(config.server.port, 8080);
    assert_eq!(config.mongodb.host, "localhost");
    assert_eq!(config.mongodb.port, 27017);
    assert_eq!(config.mongodb.auth_db, "admin");
    assert_eq!(config.mongodb.username, "");
    assert_eq!(config.mongodb.password, "");
    assert_eq!(config.mongodb.db, "bnplanner");
    assert_eq!(config.osu.client_id, "");
    assert_eq!(config.osu.client_secret, "");
    assert_eq!(config.osu.redirect_uri, "");
    assert_eq!(config.osu.min_request_interval_millis, 250);
    assert!(!config.osu.background_sync.enabled);
    assert_eq!(config.osu.background_sync.per_minute, 6);
    assert!(!config.osu.follow_events.enabled);
    assert_eq!(config.osu.follow_events.every_seconds, 60);
    assert!(config.osu.follow_events.import_missing);
    assert!(!config.osu.follow_groups.enabled);
    assert_eq!(config.osu.follow_groups.every_seconds, 600);
    assert_eq!(config.osu.history_import.per_minute, 60);
    assert_eq!(config.login.website_url, "http://localhost:3000");
    assert!(!config.login.secure_cookie);
    assert!(!config.beatmaps.keep_old);
    assert_eq!(config.planner.wait_millis, 25000);
    assert_eq!(config.planner.developers, "2369776");
    assert_eq!(
        config.cors.uris,
        "http://localhost:3000,http://localhost:8080"
    );
    assert_eq!(config.cors.methods, "GET,POST,PUT,OPTIONS,DELETE,PATCH");
    assert_eq!(
        config.cors.headers,
        "origin,content-type,accept,x-requested-with,x-csrf-token"
    );
    assert!(!config.discord.enabled);
    assert_eq!(config.discord.token, "");
    assert!(!config.discord.weekly_summary.enabled);
    assert_eq!(config.discord.weekly_summary.cron, "0 0 9 * * MON");
    assert_eq!(config.logging.level.root, "info");
}

#[test]
fn a_file_overrides_the_defaults() {
    let file = TempFile::new(
        "file.yml",
        "mongodb:\n  host: mongo.example.com\n  db: other\nosu.background-sync:\n  enabled: true\n  per-minute: 12\nplanner.developers: 1,2\n",
    );
    let config = Config::load(&Sources {
        files: vec![file.0.clone()],
        env: Vec::new(),
    })
    .unwrap();

    assert_eq!(config.mongodb.host, "mongo.example.com");
    assert_eq!(config.mongodb.db, "other");
    assert_eq!(
        config.mongodb.port, 27017,
        "keys not in the file keep their default"
    );
    assert!(config.osu.background_sync.enabled);
    assert_eq!(config.osu.background_sync.per_minute, 12);
    assert_eq!(config.planner.developers, "1,2");
}

#[test]
fn the_secrets_override_the_file_and_are_read_as_spring_reads_them() {
    let file = TempFile::new(
        "app.yml",
        "mongodb:\n  password: from-file\n  username: planner\n",
    );
    // The secret on AWS is JSON with dotted and camelCase keys, and a number where text is expected
    let secrets = TempFile::new(
        "secrets.yml",
        r#"{"mongodb.password": "s3cret", "osu.clientId": 12345, "osu.clientSecret": "abc", "unknown.key": 1}"#,
    );
    let config = Config::load(&Sources {
        files: vec![file.0.clone(), secrets.0.clone()],
        env: Vec::new(),
    })
    .unwrap();

    assert_eq!(config.mongodb.username, "planner");
    assert_eq!(config.mongodb.password, "s3cret");
    assert_eq!(config.osu.client_id, "12345");
    assert_eq!(config.osu.client_secret, "abc");
}

#[test]
fn missing_files_are_skipped() {
    let config = Config::load(&Sources {
        files: vec![PathBuf::from("does/not/exist.yml")],
        env: Vec::new(),
    })
    .unwrap();

    assert_eq!(config, Config::default());
}

#[test]
fn environment_variables_override_the_files() {
    let file = TempFile::new(
        "env.yml",
        "mongodb:\n  host: from-file\n  db: from-file\nserver.port: 9000\n",
    );
    let config = Config::load(&Sources {
        files: vec![file.0.clone()],
        env: env(&[
            ("MONGODB_HOST", "from-env"),
            ("MONGODB_AUTHDB", "users"),
            ("SERVER_PORT", "9090"),
            ("OSU_FOLLOWEVENTS_ENABLED", "TRUE"),
            // As Beanstalk passes its settings
            ("osu.clientId", "777"),
            ("login.website-url", "https://example.com"),
            ("login.secure-cookie", "true"),
            ("PATH", "C:\\Windows"),
        ]),
    })
    .unwrap();

    assert_eq!(config.mongodb.host, "from-env");
    assert_eq!(config.mongodb.db, "from-file");
    assert_eq!(config.mongodb.auth_db, "users");
    assert_eq!(config.server.port, 9090);
    assert!(config.osu.follow_events.enabled);
    assert_eq!(config.osu.client_id, "777");
    assert_eq!(config.login.website_url, "https://example.com");
    assert!(config.login.secure_cookie);
}

#[test]
fn port_from_beanstalk_wins_over_server_port() {
    let file = TempFile::new(
        "port.yml",
        "server.port: 9000
",
    );
    let config = Config::load(&Sources {
        files: vec![file.0.clone()],
        env: env(&[("SERVER_PORT", "9090"), ("PORT", "5000")]),
    })
    .unwrap();

    assert_eq!(config.server.port, 5000);
}

#[test]
fn server_port_is_the_fallback_without_port() {
    let config = Config::load(&Sources {
        files: Vec::new(),
        env: env(&[("SERVER_PORT", "9090")]),
    })
    .unwrap();

    assert_eq!(config.server.port, 9090);
}

#[test]
fn an_invalid_port_names_the_variable() {
    let error = Config::load(&Sources {
        files: Vec::new(),
        env: env(&[("PORT", "eighty")]),
    })
    .unwrap_err();

    assert!(error.to_string().contains("PORT"), "{error}");
}

#[test]
fn a_value_of_the_wrong_type_names_where_it_came_from() {
    let error = Config::load(&Sources {
        files: Vec::new(),
        env: env(&[("SERVER_PORT", "eighty")]),
    })
    .unwrap_err();

    assert!(error.to_string().contains("SERVER_PORT"), "{error}");
}

#[test]
fn invalid_yaml_names_the_file() {
    let file = TempFile::new("broken.yml", "mongodb: [unclosed");
    let error = Config::load(&Sources {
        files: vec![file.0.clone()],
        env: Vec::new(),
    })
    .unwrap_err();

    assert!(error.to_string().contains("broken.yml"), "{error}");
}
