//! Reading the fields of documents the way the Kotlin backend's `Document.getString` and friends do, and writing many at once.

use std::str::FromStr;

use mongodb::bson::{Bson, Document, doc};
use mongodb::{Collection, Cursor, Database};

use super::{Result, StoreError};
use crate::model::{Id, Time};

/// The largest number of documents the Kotlin backend writes or asks for at once (`BeatmapDataSource.BATCH_SIZE`)
pub const BATCH_SIZE: usize = 500;

fn wrong(document: &Document, key: &str, expected: &str) -> StoreError {
    StoreError::Document(format!(
        "{key} of {} is {:?}, expected {expected}",
        document
            .get("_id")
            .map_or_else(|| "a document".to_owned(), ToString::to_string),
        document.get(key)
    ))
}

/// A field that's missing or `null` is `None`, as in the Kotlin backend
fn field<'a>(document: &'a Document, key: &str) -> Option<&'a Bson> {
    document
        .get(key)
        .filter(|value| !matches!(value, Bson::Null))
}

pub fn string<'a>(document: &'a Document, key: &str) -> Result<&'a str> {
    optional_string(document, key)?.ok_or_else(|| wrong(document, key, "text"))
}

pub fn optional_string<'a>(document: &'a Document, key: &str) -> Result<Option<&'a str>> {
    match field(document, key) {
        None => Ok(None),
        Some(Bson::String(text)) => Ok(Some(text)),
        Some(_) => Err(wrong(document, key, "text")),
    }
}

/// An osu! id, stored as a number or as text
pub fn id(document: &Document, key: &str) -> Result<Id> {
    optional_id(document, key)?.ok_or_else(|| wrong(document, key, "an id"))
}

pub fn optional_id(document: &Document, key: &str) -> Result<Option<Id>> {
    field(document, key)
        .map(|value| Id::from_bson(value).ok_or_else(|| wrong(document, key, "an id")))
        .transpose()
}

pub fn time(document: &Document, key: &str) -> Result<Time> {
    optional_time(document, key)?.ok_or_else(|| wrong(document, key, "a date"))
}

pub fn optional_time(document: &Document, key: &str) -> Result<Option<Time>> {
    match field(document, key) {
        None => Ok(None),
        Some(Bson::DateTime(date)) => Ok(Some(Time::from_bson(*date))),
        Some(_) => Err(wrong(document, key, "a date")),
    }
}

/// The default when missing or `null`
pub fn boolean(document: &Document, key: &str, default: bool) -> Result<bool> {
    optional_boolean(document, key).map(|value| value.unwrap_or(default))
}

pub fn optional_boolean(document: &Document, key: &str) -> Result<Option<bool>> {
    match field(document, key) {
        None => Ok(None),
        Some(Bson::Boolean(value)) => Ok(Some(*value)),
        Some(_) => Err(wrong(document, key, "true or false")),
    }
}

/// Any kind of number, the default when missing or `null`
pub fn int(document: &Document, key: &str, default: i32) -> Result<i32> {
    optional_int(document, key).map(|value| value.unwrap_or(default))
}

pub fn optional_int(document: &Document, key: &str) -> Result<Option<i32>> {
    match field(document, key) {
        None => Ok(None),
        Some(Bson::Int32(number)) => Ok(Some(*number)),
        Some(Bson::Int64(number)) => i32::try_from(*number)
            .map(Some)
            .map_err(|_| wrong(document, key, "a 32-bit number")),
        Some(Bson::Double(number))
            if number.fract() == 0.0 && number.abs() <= f64::from(i32::MAX) =>
        {
            Ok(Some(*number as i32))
        }
        Some(_) => Err(wrong(document, key, "a number")),
    }
}

pub fn optional_long(document: &Document, key: &str) -> Result<Option<i64>> {
    match field(document, key) {
        None => Ok(None),
        Some(Bson::Int32(number)) => Ok(Some(i64::from(*number))),
        Some(Bson::Int64(number)) => Ok(Some(*number)),
        Some(_) => Err(wrong(document, key, "a number")),
    }
}

/// A value of an enum stored by its name
pub fn named<T: FromStr>(document: &Document, key: &str) -> Result<T> {
    let text = string(document, key)?;
    text.parse()
        .map_err(|_| wrong(document, key, std::any::type_name::<T>()))
}

pub fn optional_named<T: FromStr>(document: &Document, key: &str) -> Result<Option<T>> {
    optional_string(document, key)?
        .map(|text| {
            text.parse()
                .map_err(|_| wrong(document, key, std::any::type_name::<T>()))
        })
        .transpose()
}

pub fn list<'a>(document: &'a Document, key: &str) -> Result<&'a [Bson]> {
    optional_list(document, key)?.ok_or_else(|| wrong(document, key, "a list"))
}

pub fn optional_list<'a>(document: &'a Document, key: &str) -> Result<Option<&'a [Bson]>> {
    match field(document, key) {
        None => Ok(None),
        Some(Bson::Array(values)) => Ok(Some(values)),
        Some(_) => Err(wrong(document, key, "a list")),
    }
}

/// A list of documents
pub fn documents<'a>(
    document: &'a Document,
    key: &str,
) -> Result<impl Iterator<Item = Result<&'a Document>>> {
    let values = list(document, key)?;
    Ok(values.iter().map(move |value| match value {
        Bson::Document(item) => Ok(item),
        _ => Err(wrong(document, key, "a list of documents")),
    }))
}

/// A list of texts, each read with `parse`
pub fn parsed_list<T: FromStr>(document: &Document, key: &str) -> Result<Vec<T>> {
    optional_parsed_list(document, key)?.ok_or_else(|| wrong(document, key, "a list"))
}

pub fn optional_parsed_list<T: FromStr>(document: &Document, key: &str) -> Result<Option<Vec<T>>> {
    let Some(values) = optional_list(document, key)? else {
        return Ok(None);
    };
    values
        .iter()
        .map(|value| match value {
            Bson::String(text) => text
                .parse()
                .map_err(|_| wrong(document, key, std::any::type_name::<T>())),
            _ => Err(wrong(document, key, "a list of texts")),
        })
        .collect::<Result<Vec<T>>>()
        .map(Some)
}

/// Text, or `null` without it, as the Kotlin backend appends optional fields
pub fn text_or_null(value: Option<impl ToString>) -> Bson {
    value.map_or(Bson::Null, |value| Bson::String(value.to_string()))
}

/// The names of enum values as a list
pub fn names<T: ToString>(values: impl IntoIterator<Item = T>) -> Bson {
    Bson::Array(
        values
            .into_iter()
            .map(|value| Bson::String(value.to_string()))
            .collect(),
    )
}

/// Every document of a cursor
pub async fn collect(mut cursor: Cursor<Document>) -> Result<Vec<Document>> {
    let mut documents = Vec::new();
    while cursor.advance().await? {
        documents.push(cursor.deserialize_current()?);
    }
    Ok(documents)
}

/// Every document of the collection, in the order MongoDB gives them
pub async fn all(collection: &Collection<Document>) -> Result<Vec<Document>> {
    collect(collection.find(doc! {}).await?).await
}

/// Replaces each document by its `_id` or adds it, in one command, like a `bulkWrite` of `ReplaceOneModel`s with upsert in the
/// Kotlin backend. The driver's own bulk write needs MongoDB 8, this works with every version.
pub async fn replace_all(
    database: &Database,
    collection: &str,
    documents: Vec<Document>,
) -> Result<()> {
    if documents.is_empty() {
        return Ok(());
    }
    let updates: Vec<Document> = documents
        .into_iter()
        .map(|document| {
            let id = document.get("_id").cloned().unwrap_or(Bson::Null);
            doc! { "q": { "_id": id }, "u": document, "upsert": true }
        })
        .collect();
    let answer = database
        .run_command(doc! { "update": collection, "updates": updates, "ordered": true })
        .await?;
    match answer.get("writeErrors") {
        Some(Bson::Array(errors)) if !errors.is_empty() => Err(StoreError::Document(format!(
            "Could not write to {collection}: {errors:?}"
        ))),
        _ => Ok(()),
    }
}
