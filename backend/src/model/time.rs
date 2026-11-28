use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use mongodb::bson;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const MILLIS_PER_DAY: i64 = 86_400_000;

/// A moment in milliseconds since 1970 (UTC), as MongoDB keeps dates and the Kotlin backend keeps stored beatmaps.
///
/// One number instead of an object. Milliseconds is all MongoDB stores, so a time never changes by being stored and read again
/// (the Kotlin backend truncates its `Instant`s for the same reason). It fixes the Kotlin quirk of the answer of adding a beatmap
/// having its times at full precision, as there is none.
///
/// Written in JSON as Jackson writes an `Instant`: ISO text in UTC, with milliseconds only when they aren't zero
/// (`2024-01-01T10:00:00Z`, `2024-04-01T10:00:00.500Z`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Time(i64);

impl Time {
    pub const fn from_millis(millis: i64) -> Self {
        Time(millis)
    }

    pub const fn millis(self) -> i64 {
        self.0
    }

    /// Whole seconds since 1970, rounded down like `Instant.getEpochSecond`, as the ranked feed sends them
    pub const fn seconds(self) -> i64 {
        self.0.div_euclid(1000)
    }

    pub fn now() -> Self {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is after 1970");
        Time(i64::try_from(since.as_millis()).expect("the clock is before the year 292,000,000"))
    }

    pub const fn plus_millis(self, millis: i64) -> Self {
        Time(self.0 + millis)
    }

    pub const fn plus_seconds(self, seconds: i64) -> Self {
        Time(self.0 + seconds * 1000)
    }

    /// The day it is in UTC
    pub const fn date(self) -> Date {
        Date::from_days(self.0.div_euclid(MILLIS_PER_DAY) as i32)
    }

    pub fn to_bson(self) -> bson::DateTime {
        bson::DateTime::from_millis(self.0)
    }

    pub fn from_bson(date: bson::DateTime) -> Self {
        Time(date.timestamp_millis())
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let millis_of_day = self.0.rem_euclid(MILLIS_PER_DAY);
        let seconds = millis_of_day / 1000;
        write!(
            f,
            "{}T{:02}:{:02}:{:02}",
            self.date(),
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )?;
        match millis_of_day % 1000 {
            0 => f.write_str("Z"),
            millis => write!(f, ".{millis:03}Z"),
        }
    }
}

/// Text that isn't a time or date the way ISO and Jackson write them
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidTime(pub String);

impl fmt::Display for InvalidTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Not a time or date: {:?}", self.0)
    }
}

impl std::error::Error for InvalidTime {}

fn number(text: &str, digits: usize) -> Option<i64> {
    (text.len() == digits && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

/// Reads ISO text like `2024-01-01T10:00:00Z`, `2024-01-01T10:00:00.5Z` or `2024-01-01T12:00:00+02:00`, as Jackson reads an
/// `Instant`. Digits past the milliseconds are dropped.
impl FromStr for Time {
    type Err = InvalidTime;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidTime(text.to_owned());
        let (date, rest) = text.split_once(['T', 't']).ok_or_else(invalid)?;
        let date: Date = date.parse().map_err(|_| invalid())?;

        let (clock, offset_millis) = if let Some(clock) = rest.strip_suffix(['Z', 'z']) {
            (clock, 0)
        } else {
            let at = rest.rfind(['+', '-']).ok_or_else(invalid)?;
            let (clock, offset) = rest.split_at(at);
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            let (hours, minutes) = offset[1..].split_once(':').ok_or_else(invalid)?;
            let hours = number(hours, 2).ok_or_else(invalid)?;
            let minutes = number(minutes, 2).ok_or_else(invalid)?;
            (clock, sign * (hours * 3600 + minutes * 60) * 1000)
        };

        let (clock, fraction) = match clock.split_once('.') {
            Some((clock, fraction)) => (clock, Some(fraction)),
            None => (clock, None),
        };
        let parts: Vec<&str> = clock.split(':').collect();
        let part = |index: usize, max: i64| {
            number(parts[index], 2)
                .filter(|value| *value <= max)
                .ok_or_else(invalid)
        };
        let (hours, minutes, seconds) = match parts.len() {
            2 if fraction.is_none() => (part(0, 23)?, part(1, 59)?, 0),
            3 => (part(0, 23)?, part(1, 59)?, part(2, 59)?),
            _ => return Err(invalid()),
        };
        let fraction = fraction.unwrap_or("0");
        if fraction.is_empty()
            || fraction.len() > 9
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        let millis = fraction
            .bytes()
            .chain(std::iter::repeat(b'0'))
            .take(3)
            .fold(0, |millis, digit| millis * 10 + i64::from(digit - b'0'));

        let millis_of_day = ((hours * 60 + minutes) * 60 + seconds) * 1000 + millis;
        Ok(Time(
            i64::from(date.days()) * MILLIS_PER_DAY + millis_of_day - offset_millis,
        ))
    }
}

impl Serialize for Time {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Time {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// A day without a time, like a `LocalDate` of the Kotlin backend, written as `2024-01-31`. Kept as days since 1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Date(i32);

impl Date {
    pub const fn from_days(days: i32) -> Self {
        Date(days)
    }

    /// Days since 1 January 1970
    pub const fn days(self) -> i32 {
        self.0
    }

    /// `None` for a day that doesn't exist, like 30 February
    pub fn from_ymd(year: i32, month: u32, day: u32) -> Option<Self> {
        let days_in_month = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            _ => return None,
        };
        (1..=days_in_month)
            .contains(&day)
            .then(|| Date(days_from_civil(year, month, day)))
    }

    pub const fn ymd(self) -> (i32, u32, u32) {
        civil_from_days(self.0)
    }

    pub const fn year(self) -> i32 {
        self.ymd().0
    }

    pub const fn plus_days(self, days: i32) -> Self {
        Date(self.0 + days)
    }

    /// The start of the day in UTC
    pub const fn start(self) -> Time {
        Time(self.0 as i64 * MILLIS_PER_DAY)
    }

    pub fn today() -> Self {
        Time::now().date()
    }
}

// From http://howardhinnant.github.io/date_algorithms.html, which works for every day of the proleptic Gregorian calendar
const fn days_from_civil(year: i32, month: u32, day: u32) -> i32 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = (year - era * 400) as u32;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era as i32 - 719_468
}

const fn civil_from_days(days: i32) -> (i32, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = (days - era * 146_097) as u32;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era as i32 + era * 400;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = self.ymd();
        write!(f, "{year:04}-{month:02}-{day:02}")
    }
}

impl FromStr for Date {
    type Err = InvalidTime;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidTime(text.to_owned());
        let mut parts = text.split('-');
        let year = parts
            .next()
            .and_then(|part| number(part, 4))
            .ok_or_else(invalid)?;
        let month = parts
            .next()
            .and_then(|part| number(part, 2))
            .ok_or_else(invalid)?;
        let day = parts
            .next()
            .and_then(|part| number(part, 2))
            .ok_or_else(invalid)?;
        if parts.next().is_some() {
            return Err(invalid());
        }
        Date::from_ymd(year as i32, month as u32, day as u32).ok_or_else(invalid)
    }
}

impl Serialize for Date {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Date {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(text: &str) -> Time {
        text.parse().unwrap()
    }

    #[test]
    fn writes_times_as_jackson_does() {
        assert_eq!(Time::from_millis(0).to_string(), "1970-01-01T00:00:00Z");
        assert_eq!(
            time("2024-04-01T10:00:00.500Z").to_string(),
            "2024-04-01T10:00:00.500Z"
        );
        assert_eq!(
            time("2024-04-01T10:00:00.5Z").to_string(),
            "2024-04-01T10:00:00.500Z"
        );
        assert_eq!(
            time("2024-02-02T11:12:13.456789Z").to_string(),
            "2024-02-02T11:12:13.456Z"
        );
        assert_eq!(
            time("2024-02-29T23:59:59Z").to_string(),
            "2024-02-29T23:59:59Z"
        );
        assert_eq!(
            time("2024-01-01T12:00:00+02:00").to_string(),
            "2024-01-01T10:00:00Z"
        );
        assert_eq!(time("1969-12-31T23:59:59.999Z").millis(), -1);
        assert_eq!(time("1969-12-31T23:59:59.999Z").seconds(), -1);
        assert_eq!(time("2024-04-01T10:00:00.500Z").seconds(), 1_711_965_600);
    }

    #[test]
    fn refuses_what_is_not_a_time() {
        for text in [
            "",
            "2024-01-01",
            "2024-01-01T10:00:00",
            "2024-13-01T10:00:00Z",
            "2024-01-01T25:00:00Z",
            "2024-01-01T10:00:00.Z",
            "x",
        ] {
            assert!(text.parse::<Time>().is_err(), "{text}");
        }
    }

    #[test]
    fn reads_and_writes_days() {
        for text in [
            "1970-01-01",
            "2000-02-29",
            "2011-05-01",
            "1900-03-01",
            "2400-12-31",
            "1600-01-01",
        ] {
            assert_eq!(text.parse::<Date>().unwrap().to_string(), text);
        }
        assert_eq!("1970-01-02".parse::<Date>().unwrap().days(), 1);
        assert!("2023-02-29".parse::<Date>().is_err());
        assert!("2023-2-28".parse::<Date>().is_err());
        assert_eq!(
            time("2024-01-31T23:59:59Z").date().to_string(),
            "2024-01-31"
        );
    }
}
