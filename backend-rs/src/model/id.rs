use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

use mongodb::bson::Bson;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An osu! id of a beatmap set or user, as the Kotlin backend keeps them: text, which in practice is always a number.
///
/// Kept as a 32-bit number when the text reads as exactly that number (the Kotlin backend's `toStoredId`: `"5"` and `"-2"` are
/// numbers, `"007"`, `"+5"`, `"99999999999"` and `"text"` are not), so it takes 16 bytes and no allocation instead of a `String`
/// of 24 bytes plus its text. Turned back into the same text everywhere it's shown, so the difference never shows.
///
/// Ordered as text, like the Kotlin backend sorts its string ids (`"10"` before `"9"`).
#[derive(Clone)]
pub struct Id(Repr);

#[derive(Clone)]
#[allow(clippy::box_collection)]
enum Repr {
    Number(i32),
    // Boxed twice so this stays one pointer wide: the text is rare, and the id is in every beatmap and nominator
    Text(Box<String>),
}

impl Id {
    /// The missing user, which fills an open spot of a nominator (the Kotlin backend's `MISSING_USER_ID`)
    pub const MISSING: Id = Id(Repr::Number(0));

    pub const fn from_number(number: i32) -> Self {
        Id(Repr::Number(number))
    }

    /// The number, when it is one
    pub fn as_number(&self) -> Option<i32> {
        match &self.0 {
            Repr::Number(number) => Some(*number),
            Repr::Text(_) => None,
        }
    }

    pub fn is_missing(&self) -> bool {
        matches!(self.0, Repr::Number(0))
    }

    /// Calls `f` with the text of this id, without allocating
    pub fn with_str<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        match &self.0 {
            Repr::Number(number) => {
                let mut buffer = [0u8; 11];
                f(write_number(*number, &mut buffer))
            }
            Repr::Text(text) => f(text),
        }
    }

    /// As stored in `beatmaps2`: a number when it is one, otherwise the text (the Kotlin backend's `toStoredId`)
    pub fn to_stored(&self) -> Bson {
        match &self.0 {
            Repr::Number(number) => Bson::Int32(*number),
            Repr::Text(text) => Bson::String(text.as_str().to_owned()),
        }
    }

    /// Reads an id stored as a number or as text, the way the Kotlin backend reads them with `toString()`
    pub fn from_bson(value: &Bson) -> Option<Self> {
        match value {
            Bson::Int32(number) => Some(Id::from_number(*number)),
            Bson::Int64(number) => Some(Id::from(number.to_string().as_str())),
            Bson::String(text) => Some(Id::from(text.as_str())),
            _ => None,
        }
    }
}

/// Writes a number in decimal into the buffer, which fits every `i32`
fn write_number(number: i32, buffer: &mut [u8; 11]) -> &str {
    let mut rest = number.unsigned_abs();
    let mut start = buffer.len();
    loop {
        start -= 1;
        buffer[start] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    if number < 0 {
        start -= 1;
        buffer[start] = b'-';
    }
    std::str::from_utf8(&buffer[start..]).expect("digits are text")
}

impl From<&str> for Id {
    fn from(text: &str) -> Self {
        match text.parse::<i32>() {
            Ok(number) if Id::from_number(number).with_str(|canonical| canonical == text) => {
                Id::from_number(number)
            }
            _ => Id(Repr::Text(Box::new(text.to_owned()))),
        }
    }
}

impl std::str::FromStr for Id {
    type Err = std::convert::Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(Id::from(text))
    }
}

impl From<String> for Id {
    fn from(text: String) -> Self {
        Id::from(text.as_str())
    }
}

impl From<i32> for Id {
    fn from(number: i32) -> Self {
        Id::from_number(number)
    }
}

impl From<i64> for Id {
    fn from(number: i64) -> Self {
        i32::try_from(number).map_or_else(
            |_| Id(Repr::Text(Box::new(number.to_string()))),
            Id::from_number,
        )
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.with_str(|text| f.write_str(text))
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.with_str(|text| write!(f, "{text:?}"))
    }
}

// Every id has one representation, so comparing the representations is comparing the text
impl PartialEq for Id {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Repr::Number(a), Repr::Number(b)) => a == b,
            (Repr::Text(a), Repr::Text(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Id {}

impl Hash for Id {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match &self.0 {
            Repr::Number(number) => number.hash(state),
            Repr::Text(text) => text.hash(state),
        }
    }
}

impl PartialEq<str> for Id {
    fn eq(&self, other: &str) -> bool {
        self.with_str(|text| text == other)
    }
}

impl PartialEq<&str> for Id {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl Ord for Id {
    fn cmp(&self, other: &Self) -> Ordering {
        self.with_str(|a| other.with_str(|b| a.cmp(b)))
    }
}

impl PartialOrd for Id {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.with_str(|text| serializer.serialize_str(text))
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl serde::de::Visitor<'_> for Visitor {
            type Value = Id;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an osu! id as text or a number")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Id, E> {
                Ok(Id::from(text))
            }

            fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<Id, E> {
                Ok(Id::from(number))
            }

            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<Id, E> {
                Ok(Id::from(number.to_string()))
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_numbers_only_when_they_read_back_the_same() {
        for text in ["0", "5", "-2", "2147483647", "-2147483648"] {
            assert!(Id::from(text).as_number().is_some(), "{text}");
            assert_eq!(Id::from(text).to_string(), text);
        }
        for text in ["007", "+5", "99999999999", "text", "", "-0", " 5"] {
            assert_eq!(Id::from(text).as_number(), None, "{text}");
            assert_eq!(Id::from(text).to_string(), text);
        }
    }

    #[test]
    fn sorts_as_text() {
        let mut ids: Vec<Id> = ["9", "10", "abc", "-1", "100"]
            .into_iter()
            .map(Id::from)
            .collect();
        ids.sort();
        assert_eq!(ids, ["-1", "10", "100", "9", "abc"]);
    }

    #[test]
    fn is_small() {
        assert_eq!(std::mem::size_of::<Id>(), 16);
    }
}
