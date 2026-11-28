//! Query parameters read the way Spring binds them, with the same answers when one is missing or can't be converted.

use std::collections::HashSet;
use std::hash::Hash;
use std::str::FromStr;

use super::error::ApiError;
use crate::model::{BeatmapFilter, BeatmapPage, Id};

/// The parameters of a query string, in their order, decoded
pub struct Params(Vec<(String, String)>);

impl Params {
    pub fn parse(query: Option<&str>) -> Self {
        Params(
            form_urlencoded::parse(query.unwrap_or_default().as_bytes())
                .map(|(name, value)| (name.into_owned(), value.into_owned()))
                .collect(),
        )
    }

    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.0
            .iter()
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The value of a parameter given once; given more often Spring joins them with commas
    pub fn text(&self, name: &str) -> Option<String> {
        let values: Vec<&str> = self.values(name).collect();
        (!values.is_empty()).then(|| values.join(","))
    }

    /// An optional parameter, an empty one being missing like Spring converts it
    pub fn optional<T: FromStr>(&self, name: &str) -> Result<Option<T>, ApiError> {
        match self.text(name) {
            None => Ok(None),
            Some(text) if text.trim().is_empty() => Ok(None),
            Some(text) => text
                .parse()
                .map(Some)
                .map_err(|_| cannot_convert(name, &text)),
        }
    }

    /// `@RequestParam` that is required
    pub fn required<T: FromStr>(&self, name: &str) -> Result<T, ApiError> {
        self.optional(name)?.ok_or_else(|| {
            ApiError::BadRequest(format!("Required parameter '{name}' is not present."))
        })
    }

    /// A set of a `@ModelAttribute`: repeated and comma separated values, empty ones left out
    fn set<T: FromStr + Eq + Hash>(&self, name: &str) -> Result<Option<HashSet<T>>, String> {
        let Some(text) = self.text(name) else {
            return Ok(None);
        };
        text.split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(|part| part.parse().map_err(|_| text.clone()))
            .collect::<Result<HashSet<T>, String>>()
            .map(Some)
            .map_err(|text| format!("Failed to convert '{name}' with value: '{text}'"))
    }

    /// `@ModelAttribute filter: BeatmapFilter`, with every field that is wrong in the answer
    pub fn beatmap_filter(&self) -> Result<BeatmapFilter, ApiError> {
        let mut errors = Vec::new();
        let page = match self.optional::<BeatmapPage>("page") {
            Ok(Some(page)) => Some(page),
            // The filter can't be made without it
            Ok(None) => {
                errors.push("A required parameter is not present.".to_string());
                None
            }
            Err(ApiError::BadRequest(detail)) => {
                errors.push(detail);
                None
            }
            Err(other) => return Err(other),
        };
        let search = self.text("search");
        let nominators = self.set::<Id>("nominators").unwrap_or_else(|error| {
            errors.push(error);
            None
        });
        let gamemodes = self.set("gamemodes").unwrap_or_else(|error| {
            errors.push(error);
            None
        });
        match page {
            Some(page) if errors.is_empty() => Ok(BeatmapFilter {
                page,
                search,
                nominators,
                gamemodes,
            }),
            _ => Err(ApiError::BadRequest(errors.join(" "))),
        }
    }
}

fn cannot_convert(name: &str, text: &str) -> ApiError {
    ApiError::BadRequest(format!("Failed to convert '{name}' with value: '{text}'"))
}
