//! Spring's cron expressions, in UTC: `second minute hour day-of-month month day-of-week`, like `0 0 9 * * MON`.
//!
//! Written here rather than taken from the `cron` crate, which numbers the days of the week from Sunday = 1 where Spring has
//! Monday = 1 (and Sunday 0 or 7), and brings chrono next to jiff. Supports what Spring does apart from `L`, `W` and `#`:
//! `*`, `?`, numbers, names (`MON`, `JAN`), ranges `1-5`, steps `*/15` and `10-30/5`, lists `1,15`, and the macros
//! `@yearly`, `@annually`, `@monthly`, `@weekly`, `@daily`, `@midnight` and `@hourly`. As in Spring, every field has to
//! match, also the day of the month and of the week together.

use std::fmt;

use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::Offset;

/// When something runs
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    seconds: u64,
    minutes: u64,
    hours: u32,
    days: u32,
    months: u16,
    /// Sunday is 0
    weekdays: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidCron {
    pub expression: String,
    pub reason: String,
}

impl fmt::Display for InvalidCron {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Invalid cron expression '{}': {}",
            self.expression, self.reason
        )
    }
}

impl std::error::Error for InvalidCron {}

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const WEEKDAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
/// Long enough to reach the next February 29th, which can be eight years away
const MAX_DAYS_AHEAD: i32 = 366 * 8 + 1;

impl Schedule {
    pub fn parse(expression: &str) -> Result<Self, InvalidCron> {
        let invalid = |reason: String| InvalidCron {
            expression: expression.to_owned(),
            reason,
        };
        let expanded = match expression.trim().to_ascii_lowercase().as_str() {
            "@yearly" | "@annually" => "0 0 0 1 1 *".to_owned(),
            "@monthly" => "0 0 0 1 * *".to_owned(),
            "@weekly" => "0 0 0 * * 0".to_owned(),
            "@daily" | "@midnight" => "0 0 0 * * *".to_owned(),
            "@hourly" => "0 0 * * * *".to_owned(),
            _ => expression.trim().to_ascii_uppercase(),
        };
        let fields: Vec<&str> = expanded.split_whitespace().collect();
        let [second, minute, hour, day, month, weekday] = fields[..] else {
            return Err(invalid(format!("has {} fields instead of 6", fields.len())));
        };

        let weekdays = field(weekday, 0, 7, &WEEKDAYS).map_err(&invalid)?;
        Ok(Schedule {
            seconds: field(second, 0, 59, &[]).map_err(&invalid)?,
            minutes: field(minute, 0, 59, &[]).map_err(&invalid)?,
            hours: field(hour, 0, 23, &[]).map_err(&invalid)? as u32,
            days: field(day, 1, 31, &[]).map_err(&invalid)? as u32,
            months: field(month, 1, 12, &MONTHS).map_err(&invalid)? as u16,
            // 7 is Sunday as well
            weekdays: ((weekdays | (weekdays >> 7)) & 0x7F) as u8,
        })
    }

    /// The first time after `now`, to the second
    pub fn next_after(&self, now: Timestamp) -> Timestamp {
        let now = Offset::UTC.to_datetime(now);
        let mut date = now.date();
        for _ in 0..MAX_DAYS_AHEAD {
            if self.runs_on(date) {
                let after = (date == now.date()).then(|| now.time());
                if let Some(time) = self.first_time(after) {
                    return Offset::UTC
                        .to_timestamp(DateTime::from_parts(date, time))
                        .expect("a time within jiff's range");
                }
            }
            date = date.tomorrow().expect("a date within jiff's range");
        }
        // Only an expression like `0 0 0 30 FEB *`, which never comes, gets here
        Timestamp::MAX
    }

    fn runs_on(&self, date: Date) -> bool {
        has(u64::from(self.days), date.day() as u32)
            && has(u64::from(self.months), date.month() as u32)
            && has(
                u64::from(self.weekdays),
                date.weekday().to_sunday_zero_offset() as u32,
            )
    }

    /// The first time of a day this runs, after `after` when given
    fn first_time(&self, after: Option<Time>) -> Option<Time> {
        let start = after.map_or(0, |time| {
            time.hour() as i32 * 3600 + time.minute() as i32 * 60 + time.second() as i32 + 1
        });
        for hour in 0..24 {
            if !has(u64::from(self.hours), hour) {
                continue;
            }
            for minute in 0..60 {
                if !has(self.minutes, minute) {
                    continue;
                }
                for second in 0..60 {
                    let at = hour as i32 * 3600 + minute as i32 * 60 + second as i32;
                    if at >= start && has(self.seconds, second) {
                        return Some(Time::constant(hour as i8, minute as i8, second as i8, 0));
                    }
                }
            }
        }
        None
    }
}

fn has(set: u64, value: u32) -> bool {
    set & (1 << value) != 0
}

/// The values of a field as bits, from `min` to `max`
fn field(text: &str, min: u32, max: u32, names: &[&str]) -> Result<u64, String> {
    let mut set = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => {
                let step: u32 = step
                    .parse()
                    .ok()
                    .filter(|step| *step > 0)
                    .ok_or_else(|| format!("'{part}' has no valid step"))?;
                (range, step)
            }
            None => (part, 1),
        };
        let (from, to) = if range == "*" || range == "?" {
            (min, max)
        } else if let Some((from, to)) = range.split_once('-') {
            (value(from, min, max, names)?, value(to, min, max, names)?)
        } else {
            let from = value(range, min, max, names)?;
            // `5/10` is every 10 from 5
            (from, if part.contains('/') { max } else { from })
        };
        if from > to {
            return Err(format!("'{part}' goes backwards"));
        }
        for value in (from..=to).step_by(step as usize) {
            set |= 1 << value;
        }
    }
    Ok(set)
}

fn value(text: &str, min: u32, max: u32, names: &[&str]) -> Result<u32, String> {
    let value = match names.iter().position(|name| *name == text) {
        // Months are counted from 1, days of the week from 0
        Some(index) => index as u32 + min,
        None => text
            .parse()
            .map_err(|_| format!("'{text}' is not a number"))?,
    };
    if value < min || value > max {
        return Err(format!("{value} is not from {min} to {max}"));
    }
    Ok(value)
}
