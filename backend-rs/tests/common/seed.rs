//! The documents of `contract/seed/`, the database the Kotlin backend's answers were recorded on, as the Kotlin backend writes
//! them. See `contract/README.md`.

use std::path::PathBuf;

use mongodb::Database;
use mongodb::bson::{Bson, Document, RawDocumentBuf, doc};

pub fn directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../contract/seed")
}

/// Each collection of the seed with its documents, in the order of the files. Fields keep their order (serde_json's
/// `preserve_order` is on for the tests), so the documents are byte for byte what the Kotlin backend stores.
pub fn collections() -> Vec<(String, Vec<Document>)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(directory())
        .expect("contract/seed/ exists")
        .map(|entry| entry.expect("lists contract/seed/").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap();
            let json: serde_json::Value =
                serde_json::from_str(&text).unwrap_or_else(|error| panic!("{path:?}: {error}"));
            let documents =
                match Bson::try_from(json).unwrap_or_else(|error| panic!("{path:?}: {error}")) {
                    Bson::Array(values) => values
                        .into_iter()
                        .map(|value| match value {
                            Bson::Document(document) => document,
                            other => panic!("{path:?} has {other:?} instead of a document"),
                        })
                        .collect(),
                    other => panic!("{path:?} is {other:?} instead of a list"),
                };
            (name, documents)
        })
        .collect()
}

/// The documents of one collection of the seed
pub fn documents(collection: &str) -> Vec<Document> {
    collections()
        .into_iter()
        .find(|(name, _)| name == collection)
        .unwrap_or_else(|| panic!("contract/seed/{collection}.json exists"))
        .1
}

/// Puts the seed in the database, as the Kotlin test does before the backend starts
pub async fn load(database: &Database) {
    for (collection, documents) in collections() {
        database
            .collection::<Document>(&collection)
            .insert_many(documents)
            .await
            .unwrap_or_else(|error| panic!("Can't load {collection}: {error}"));
    }
}

/// The documents of a collection as MongoDB has them, byte for byte, in the order it gives them
pub async fn raw_documents(database: &Database, collection: &str) -> Vec<RawDocumentBuf> {
    let mut cursor = database
        .collection::<RawDocumentBuf>(collection)
        .find(doc! {})
        .await
        .unwrap();
    let mut documents = Vec::new();
    while cursor.advance().await.unwrap() {
        documents.push(cursor.current().to_raw_document_buf());
    }
    documents
}

/// The documents of a collection, in the order MongoDB gives them
pub async fn stored_documents(database: &Database, collection: &str) -> Vec<Document> {
    raw_documents(database, collection)
        .await
        .iter()
        .map(|raw| Document::try_from(raw.as_ref()).unwrap())
        .collect()
}

/// Adds a document written as Extended JSON, like `TestMongo.insert` of the Kotlin tests
pub async fn insert_json(database: &Database, collection: &str, json: &str) {
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    let Bson::Document(document) = Bson::try_from(value).unwrap() else {
        panic!("{json} is not a document");
    };
    database
        .collection::<Document>(collection)
        .insert_one(document)
        .await
        .unwrap();
}

/// A document written as Extended JSON, like `Document.parse` of the Kotlin tests
pub fn parse(json: &str) -> Document {
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    match Bson::try_from(value).unwrap() {
        Bson::Document(document) => document,
        other => panic!("{other:?} is not a document"),
    }
}

/// The bytes of a document as MongoDB would store them
pub fn bytes(document: &Document) -> Vec<u8> {
    RawDocumentBuf::from_document(document)
        .unwrap()
        .into_bytes()
}
