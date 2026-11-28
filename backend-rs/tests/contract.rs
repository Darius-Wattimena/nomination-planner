//! Replays `contract/` against the Rust backend: the answers the Kotlin backend gave to every endpoint, for each role, on the
//! database of `contract/seed/`. See `contract/README.md` and "Replaying contract/" in `backend-rs/README.md`.
//!
//! The test passes as long as every step of `tests/contract/passing.txt` is answered as recorded. The summary is printed and
//! written to `target/contract-report.md`.
//!
//! With `CONTRACT_KOTLIN_JAR` set to the jar of the Kotlin backend (`./gradlew bootJar` in `backend/`), it replays against that
//! one instead, to check the replay itself: then it only reports, to `target/contract-report-kotlin.md`.

#[path = "common/mod.rs"]
mod common;

#[path = "contract/compare.rs"]
mod compare;
#[path = "contract/discord.rs"]
mod discord;
#[path = "contract/fake_osu.rs"]
mod fake_osu;
#[path = "contract/files.rs"]
mod files;
#[path = "contract/replay.rs"]
mod replay;
#[path = "contract/report.rs"]
mod report;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bnplanner::config::{Config, Sources};
use common::{TestDb, test_mongo};
use discord::RecordingDiscord;
use fake_osu::FakeOsu;
use replay::Replay;
use tokio::net::TcpListener;

/// The settings the Kotlin backend was recorded with (`backend/src/test/resources/application.yml` and `ApiTest`), as keys
/// like those of a config file. Keys the Rust backend doesn't have yet are left out by `Config::load`, and count once added.
fn settings(osu_url: &str) -> Vec<(String, String)> {
    [
        ("osu.client-id", "14229"),
        ("osu.client-secret", "made-up-secret"),
        ("osu.min-request-interval-millis", "0"),
        // The osu! address, `osu.baseUrl` in Kotlin; not a key of config.rs yet
        ("osu.base-url", osu_url),
        ("login.website-url", "http://localhost:3000"),
        ("planner.developers", "2369776"),
        ("planner.wait-millis", "400"),
        ("beatmaps.keep-old", "true"),
        ("cors.uris", "http://localhost:3000,http://localhost:8080"),
        ("discord.enabled", "false"),
        ("discord.weekly-summary.enabled", "false"),
        ("osu.background-sync.enabled", "false"),
        ("osu.follow-events.enabled", "false"),
        ("osu.follow-groups.enabled", "false"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_backend_gives_the_recorded_answers() {
    // reqwest is built without a TLS provider of its own (the osu! and Discord clients pick ring), so this test picks it too
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut steps = files::read_steps();
    let passing = files::read_passing();
    let intended = files::read_intended();

    // The seed is in MongoDB before the backend starts, as some of it is only read then
    let test_db = TestDb::new().await;
    files::load_seed(&test_db.db).await;
    let osu = FakeOsu::start(&files::contract_dir().join("osu")).await;

    let kotlin_jar = std::env::var_os("CONTRACT_KOTLIN_JAR").map(PathBuf::from);
    let mut mongo = test_mongo();
    mongo.db = test_db.name().to_string();
    // Stopped when the test ends
    let _kotlin;
    let mut developer = None;
    // The steps the Rust backend answers differently on purpose, see tests/contract/intended.md
    if kotlin_jar.is_none() {
        files::apply_intended(&mut steps, &intended);
    }
    let mut recorder = None;
    let (planner, jobs) = match &kotlin_jar {
        None => {
            let discord = Arc::new(RecordingDiscord::default());
            let (planner, jobs, tools) = start_rust_backend(&osu.url, mongo, discord.clone()).await;
            developer = Some(tools);
            recorder = Some(discord);
            (planner, Some(jobs))
        }
        Some(jar) => {
            let (planner, process) = start_kotlin_backend(jar, &osu.url, &mongo).await;
            _kotlin = process;
            (planner, None)
        }
    };

    let mut replay = Replay::new(&planner, osu);
    replay.jobs = jobs;
    replay.developer = developer;
    replay.discord = recorder;
    replay.log_in_roles().await;
    let results = replay.run(&steps).await;
    let mut report = report::build(&results, &passing, &replay.login_failures());
    if kotlin_jar.is_none() && !intended.is_empty() {
        report.text.push_str(
            "
## Answered differently from Kotlin on purpose (tests/contract/intended.md)

",
        );
        for difference in &intended {
            report.text.push_str(&format!(
                "- {}: {} instead of the recorded answer. {}
",
                difference.id, difference.response.status, difference.why
            ));
        }
    }

    println!("{}", report.text);
    let name = if kotlin_jar.is_some() {
        "contract-report-kotlin.md"
    } else {
        "contract-report.md"
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(error) = std::fs::write(&path, &report.text) {
        println!("Can't write {}: {error}", path.display());
    }

    assert_eq!(results.len(), steps.len(), "every step is replayed");
    if kotlin_jar.is_some() {
        println!(
            "{} of {} steps pass on the Kotlin backend",
            report.passed,
            results.len()
        );
        return;
    }
    assert!(
        report.regressions.is_empty() && report.unknown.is_empty(),
        "{} steps of tests/contract/passing.txt are no longer answered as recorded, see {}:\n{}{}",
        report.regressions.len() + report.unknown.len(),
        path.display(),
        report.regressions.join("\n"),
        report
            .unknown
            .iter()
            .map(|id| format!("\n{id}: not a step"))
            .collect::<String>(),
    );
    if !report.newly_passing.is_empty() {
        println!(
            "{} steps pass that aren't on tests/contract/passing.txt yet, add them: {}",
            report.newly_passing.len(),
            report.newly_passing.join(" ")
        );
    }
    println!("{} of {} steps pass", report.passed, results.len());
}

/// The Rust backend in this process, on a random port, with its jobs queue to wait for and its developer tools to hold
async fn start_rust_backend(
    osu_url: &str,
    mongo: bnplanner::config::Mongo,
    discord: Arc<RecordingDiscord>,
) -> (
    String,
    Arc<bnplanner::service::OsuJobs>,
    bnplanner::routes::developer::DeveloperTools,
) {
    let mut config = Config::load(&Sources {
        files: Vec::new(),
        env: settings(osu_url),
    })
    .expect("the recorded settings are valid");
    config.mongodb = mongo;
    // The ranked feed is always current, as the Kotlin test turns the 30 seconds off
    let hooks = bnplanner::TestHooks {
        ranked_rebuild_every: Some(Duration::ZERO),
        discord: Some(discord),
        ..Default::default()
    };
    let built = bnplanner::build(&config, hooks)
        .await
        .expect("the backend starts");
    let jobs = built.services.jobs.clone();
    let developer = built.developer.clone();
    let app = built.router;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free port for the backend");
    let planner = format!("http://{}", listener.local_addr().expect("an address"));
    tokio::spawn(async move { axum::serve(listener, app).await });
    (planner, jobs, developer)
}

/// The Kotlin backend, killed when this is dropped.
struct KotlinBackend(Child);

impl Drop for KotlinBackend {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The jar of the Kotlin backend with the same settings, logging to `target/contract-kotlin.log`.
async fn start_kotlin_backend(
    jar: &Path,
    osu_url: &str,
    mongo: &bnplanner::config::Mongo,
) -> (String, KotlinBackend) {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port();
    let java = std::env::var_os("JAVA_HOME")
        .map(|home| PathBuf::from(home).join("bin").join("java"))
        .unwrap_or_else(|| PathBuf::from("java"));
    let log = std::fs::File::create(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("target/contract-kotlin.log"),
    )
    .expect("a log file");
    let mut command = Command::new(java);
    command.arg("-jar").arg(jar);
    for (key, value) in settings(osu_url) {
        command.arg(format!("--{key}={value}"));
    }
    command
        .arg(format!("--server.port={port}"))
        .arg(format!("--mongodb.host={}", mongo.host))
        .arg(format!("--mongodb.port={}", mongo.port))
        .arg(format!("--mongodb.db={}", mongo.db))
        .stdout(Stdio::from(log.try_clone().expect("the log file")))
        .stderr(Stdio::from(log));
    let process = KotlinBackend(command.spawn().expect("java starts"));

    let planner = format!("http://127.0.0.1:{port}");
    let client = reqwest::Client::new();
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let health = client
            .get(format!("{planner}/actuator/health"))
            .send()
            .await;
        if health.is_ok_and(|answer| answer.status().is_success()) {
            return (planner, process);
        }
        assert!(
            Instant::now() < deadline,
            "the Kotlin backend didn't start, see target/contract-kotlin.log"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
