//! Reading `contract/`: the recorded steps, the seed and the list of steps expected to pass.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mongodb::Database;
use mongodb::bson::{Bson, Document};
use serde::Deserialize;
use serde_json::Value;

/// `contract/` at the root of the repository.
pub fn contract_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../contract")
}

/// `tests/contract/passing.txt`
pub fn passing_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contract/passing.txt")
}

/// One file of `contract/recorded/`, see its README for every field.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub step: u32,
    pub name: String,
    #[serde(rename = "as")]
    pub role: String,
    pub request: Request,
    pub answer_after_step: Option<u32>,
    pub response: Response,
    #[serde(default)]
    pub osu_requests: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub body: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Value,
    pub body_encoding: Option<String>,
}

impl Step {
    /// The name of its file without `.json`, like `001-health`, as `passing.txt` lists it.
    pub fn id(&self) -> String {
        format!("{:03}-{}", self.step, self.name)
    }

    /// The controller of the Kotlin backend that answers it, to group the report.
    pub fn controller(&self) -> &'static str {
        controller(&self.request.path)
    }
}

pub fn controller(path: &str) -> &'static str {
    let starts = |prefix: &str| path == prefix || path.starts_with(&format!("{prefix}/"));
    if starts("/actuator") {
        "Actuator"
    } else if starts("/v2/session") || starts("/v2/logout") || starts("/oauth2") || starts("/login")
    {
        "Session"
    } else if starts("/v2/planner") {
        "Planner"
    } else if starts("/v2/beatmap") {
        "Beatmap"
    } else if starts("/v2/profile") {
        "Profile"
    } else if starts("/v2/admin") {
        "Admin"
    } else if starts("/v2/developer") {
        "Developer"
    } else {
        "Other"
    }
}

/// Every step of `contract/recorded/`, in the order of their numbers.
pub fn read_steps() -> Vec<Step> {
    let directory = contract_dir().join("recorded");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("can't read {}: {error}", directory.display()))
        .map(|entry| entry.expect("a file of contract/recorded").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    let steps: Vec<Step> = files
        .iter()
        .map(|file| {
            let text = std::fs::read_to_string(file).expect("a recorded step can be read");
            let step: Step = serde_json::from_str(&text)
                .unwrap_or_else(|error| panic!("{} is not a step: {error}", file.display()));
            let stem = file
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default();
            assert_eq!(step.id(), stem, "the file is named after its step");
            step
        })
        .collect();
    assert!(
        steps.windows(2).all(|pair| pair[0].step < pair[1].step),
        "two steps have the same number"
    );
    steps
}

/// The steps expected to pass: one id per line, `#` starts a comment.
pub fn read_passing() -> Vec<String> {
    let file = passing_file();
    let text = std::fs::read_to_string(&file)
        .unwrap_or_else(|error| panic!("can't read {}: {error}", file.display()));
    text.lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Loads every collection of `contract/seed/` into the database, as stored (MongoDB Extended JSON).
pub async fn load_seed(db: &Database) {
    let directory = contract_dir().join("seed");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("can't read {}: {error}", directory.display()))
        .map(|entry| entry.expect("a file of contract/seed").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    for file in files {
        let collection = file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("a collection name")
            .to_string();
        let text = std::fs::read_to_string(&file).expect("a seed file can be read");
        let Value::Array(values) = serde_json::from_str(&text).expect("a seed file is JSON") else {
            panic!("{} is not an array", file.display());
        };
        let documents: Vec<Document> = values
            .into_iter()
            .map(|value| match Bson::try_from(value) {
                Ok(Bson::Document(document)) => document,
                other => panic!(
                    "{} holds something else than documents: {other:?}",
                    file.display()
                ),
            })
            .collect();
        if !documents.is_empty() {
            db.collection::<Document>(&collection)
                .insert_many(documents)
                .await
                .unwrap_or_else(|error| panic!("can't load {collection}: {error}"));
        }
    }
}
