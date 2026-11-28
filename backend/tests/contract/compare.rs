//! Comparing an answer of the Rust backend with the recorded one, after the rules of `contract/README.md`: JSON as JSON (key
//! order ignored, arrays in order), placeholders matching any value of their kind, and times compared as times.

use std::collections::HashMap;
use std::fmt;
use std::sync::LazyLock;

use jiff::{SignedDuration, Timestamp};
use regex::Regex;
use serde_json::Value;

/// A time this long before the start of the run or after now still counts as `<now>`, as when recording.
const WINDOW: SignedDuration = SignedDuration::from_mins(5);

/// Like the recorder's: text that looks like an ISO time, with a zone.
static DATE_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\d{4}-\d{2}-\d{2}T[0-9:.]+(Z|[+-]\d{2}:\d{2})$").expect("a valid regex")
});

/// Every placeholder of the README's table.
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"<(now:seconds|now|token(?::\d+)?|csrf(?::[^>]+)?|session(?::[^>]+)?|state:(\d+)|code-challenge|planner|osu|today-30|today)>",
    )
    .expect("a valid regex")
});

/// What a placeholder stands for in this run.
pub struct Context {
    /// The address of the backend, for `<planner>`
    pub planner: String,
    /// The address of the fake osu!, for `<osu>`
    pub osu: String,
    /// When the run started, the earliest `<now>`
    pub start: Timestamp,
    /// `<today>` and `<today-30>`, as `2026-11-28`
    pub today: String,
    pub today_minus_30: String,
    /// The OAuth state in the `Location` the backend answered, by step, for `<state:NNN>`
    pub states: HashMap<u32, String>,
}

impl Context {
    pub fn new(planner: &str, osu: &str) -> Self {
        let start = Timestamp::now();
        Self {
            planner: planner.to_string(),
            osu: osu.to_string(),
            start,
            today: date(start),
            today_minus_30: date(start - SignedDuration::from_hours(24 * 30)),
            states: HashMap::new(),
        }
    }

    fn is_now(&self, time: Timestamp) -> bool {
        time >= self.start - WINDOW && time <= Timestamp::now() + WINDOW
    }
}

fn date(time: Timestamp) -> String {
    time.to_string()[..10].to_string()
}

/// One way an answer differs from the recorded one.
#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    /// Where in the body, like `.beatmaps[2].note`, or what of the answer, like `status`
    pub at: String,
    pub recorded: String,
    pub actual: String,
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: recorded {}, got {}",
            self.at, self.recorded, self.actual
        )
    }
}

impl Difference {
    pub fn new(
        at: impl Into<String>,
        recorded: impl Into<String>,
        actual: impl Into<String>,
    ) -> Self {
        Self {
            at: at.into(),
            recorded: recorded.into(),
            actual: actual.into(),
        }
    }
}

/// Short enough to read in a report.
pub fn show(value: Option<&Value>) -> String {
    match value {
        None => "(missing)".to_string(),
        Some(value) => shorten(&value.to_string()),
    }
}

pub fn shorten(text: &str) -> String {
    const MAX: usize = 200;
    if text.chars().count() <= MAX {
        text.to_string()
    } else {
        let short: String = text.chars().take(MAX).collect();
        format!("{short}…")
    }
}

/// Every difference between a recorded JSON body and an actual one, empty when they match.
pub fn compare_json(recorded: &Value, actual: &Value, context: &Context) -> Vec<Difference> {
    let mut differences = Vec::new();
    compare_at("", Some(recorded), Some(actual), context, &mut differences);
    differences
}

fn compare_at(
    at: &str,
    recorded: Option<&Value>,
    actual: Option<&Value>,
    context: &Context,
    differences: &mut Vec<Difference>,
) {
    let (recorded, actual) = match (recorded, actual) {
        (Some(recorded), Some(actual)) => (recorded, actual),
        (None, None) => return,
        // A field on one side only, also when the other side has it as null: Jackson leaves out nulls
        _ => {
            differences.push(Difference::new(root(at), show(recorded), show(actual)));
            return;
        }
    };

    let same = match (recorded, actual) {
        (Value::String(placeholder), actual) if placeholder == "<now:seconds>" => actual
            .as_i64()
            .and_then(|seconds| Timestamp::from_second(seconds).ok())
            .is_some_and(|time| context.is_now(time)),
        (Value::String(recorded), Value::String(actual)) => matches_text(recorded, actual, context),
        (Value::Number(recorded), Value::Number(actual)) => same_number(recorded, actual),
        (Value::Object(recorded), Value::Object(actual)) => {
            let extra = actual.keys().filter(|key| !recorded.contains_key(*key));
            for key in recorded.keys().chain(extra) {
                compare_at(
                    &format!("{at}.{key}"),
                    recorded.get(key),
                    actual.get(key),
                    context,
                    differences,
                );
            }
            true
        }
        (Value::Array(recorded_items), Value::Array(actual_items)) => {
            if recorded_items.len() != actual_items.len() {
                differences.push(Difference::new(
                    format!("{} (length)", root(at)),
                    format!("{} elements", recorded_items.len()),
                    format!("{} elements: {}", actual_items.len(), show(Some(actual))),
                ));
            }
            for (index, (recorded, actual)) in recorded_items.iter().zip(actual_items).enumerate() {
                compare_at(
                    &format!("{at}[{index}]"),
                    Some(recorded),
                    Some(actual),
                    context,
                    differences,
                );
            }
            true
        }
        (recorded, actual) => recorded == actual,
    };
    if !same {
        differences.push(Difference::new(
            root(at),
            show(Some(recorded)),
            show(Some(actual)),
        ));
    }
}

fn root(at: &str) -> String {
    if at.is_empty() {
        "(body)".to_string()
    } else {
        at.to_string()
    }
}

/// `1` and `1.0` are the same number to the website.
fn same_number(recorded: &serde_json::Number, actual: &serde_json::Number) -> bool {
    match (recorded.as_i64(), actual.as_i64()) {
        (Some(recorded), Some(actual)) => recorded == actual,
        _ => match (recorded.as_u64(), actual.as_u64()) {
            (Some(recorded), Some(actual)) => recorded == actual,
            _ => recorded.as_f64() == actual.as_f64(),
        },
    }
}

/// Whether text matches the recorded text: its placeholders match any value of their kind, and times are compared as times.
pub fn matches_text(recorded: &str, actual: &str, context: &Context) -> bool {
    if recorded == "<now>" {
        return parse_time(actual).is_some_and(|time| context.is_now(time));
    }
    if !PLACEHOLDER.is_match(recorded) {
        return match (parse_time(recorded), parse_time(actual)) {
            (Some(recorded), Some(actual)) => recorded == actual,
            _ => recorded == actual,
        };
    }

    let mut pattern = String::from("^");
    let mut last = 0;
    for found in PLACEHOLDER.captures_iter(recorded) {
        let whole = found.get(0).expect("a match");
        pattern.push_str(&regex::escape(&recorded[last..whole.start()]));
        last = whole.end();
        let replacement = match &found[1] {
            "planner" => regex::escape(&context.planner),
            "osu" => regex::escape(&context.osu),
            "today" => regex::escape(&context.today),
            "today-30" => regex::escape(&context.today_minus_30),
            // The state this backend answered, when that step was replayed
            name if name.starts_with("state:") => found
                .get(2)
                .and_then(|step| step.as_str().parse::<u32>().ok())
                .and_then(|step| context.states.get(&step))
                .map(|state| regex::escape(state))
                .unwrap_or_else(|| "[^&]+".to_string()),
            // Within a cookie or a query
            "session" | "code-challenge" => "[^;&]+".to_string(),
            // Tokens, CSRF tokens and times within other text: anything that isn't nothing
            _ => ".+?".to_string(),
        };
        pattern.push_str(&replacement);
    }
    pattern.push_str(&regex::escape(&recorded[last..]));
    pattern.push('$');
    Regex::new(&pattern).is_ok_and(|regex| regex.is_match(actual))
}

fn parse_time(text: &str) -> Option<Timestamp> {
    if DATE_TIME.is_match(text) {
        text.parse().ok()
    } else {
        None
    }
}

/// Sorts the arrays whose order means nothing the way they are recorded (README, "Arrays compared as sets").
pub fn canonical(path: &str, body: &mut Value) {
    let Value::Object(object) = body else {
        return;
    };
    let is_delta = object.get("isComplete") == Some(&Value::Bool(false));
    let mut sort = |name: &str, key: &dyn Fn(&Value) -> String| {
        if let Some(Value::Array(items)) = object.get_mut(name) {
            items.sort_by_cached_key(|item| key(item));
        }
    };
    let field = |name: &'static str| move |item: &Value| text_of(item.get(name));
    let itself = |item: &Value| text_of(Some(item));

    match path {
        "/v2/planner" | "/v2/planner/wait" => {
            sort("users", &field("osuId"));
            sort("removed", &itself);
            if is_delta {
                sort("beatmaps", &field("id"));
            }
        }
        "/v2/planner/ranked" => {
            sort("removed", &itself);
            if is_delta {
                sort("beatmaps", &field("i"));
            }
        }
        "/v2/developer/export" => {
            sort("users", &field("osuId"));
            sort("roleHistory", &|item: &Value| item.to_string());
        }
        _ => {}
    }
}

/// Text as it is, anything else as JSON: how the recorder sorted.
fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Content types compared as a browser reads them: `text/plain;charset=UTF-8` is `text/plain; charset=utf-8`.
pub fn same_content_type(recorded: Option<&str>, actual: Option<&str>) -> bool {
    fn normal(content_type: &str) -> String {
        content_type
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect()
    }
    recorded.map(normal) == actual.map(normal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn context() -> Context {
        let mut context = Context::new("http://127.0.0.1:1234", "http://127.0.0.1:5678");
        context.states.insert(301, "abc-state".to_string());
        context
    }

    fn differences(recorded: Value, actual: Value) -> Vec<String> {
        compare_json(&recorded, &actual, &context())
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn matches(recorded: Value, actual: Value) -> bool {
        let found = differences(recorded, actual);
        found.is_empty()
    }

    fn now_text() -> String {
        Timestamp::now().to_string()
    }

    #[test]
    fn the_same_json_matches() {
        assert!(matches(
            json!({"a": 1, "b": [1, "x", null, true]}),
            json!({"a": 1, "b": [1, "x", null, true]})
        ));
    }

    #[test]
    fn key_order_is_ignored() {
        let actual: Value = serde_json::from_str(r#"{"b": 2, "a": {"d": 4, "c": 3}}"#).unwrap();
        assert!(matches(json!({"a": {"c": 3, "d": 4}, "b": 2}), actual));
    }

    #[test]
    fn arrays_keep_their_order() {
        assert!(!matches(json!([1, 2, 3]), json!([3, 2, 1])));
        assert!(!matches(json!([1, 2]), json!([1, 2, 3])));
    }

    #[test]
    fn a_null_where_jackson_left_the_field_out_differs() {
        let found = differences(json!({"id": "1"}), json!({"id": "1", "guessed": null}));
        assert_eq!(found, vec![".guessed: recorded (missing), got null"]);
    }

    #[test]
    fn a_missing_field_differs() {
        let found = differences(json!({"id": "1", "note": "x"}), json!({"id": "1"}));
        assert_eq!(found, vec![".note: recorded \"x\", got (missing)"]);
    }

    #[test]
    fn a_null_field_matches_null() {
        assert!(matches(json!({"a": null}), json!({"a": null})));
    }

    #[test]
    fn every_difference_is_reported_with_where_it_is() {
        let found = differences(
            json!({"a": [{"b": 1}, {"b": 2}], "c": "x"}),
            json!({"a": [{"b": 1}, {"b": 3}], "c": "y"}),
        );
        assert_eq!(
            found,
            vec![
                ".a[1].b: recorded 2, got 3",
                ".c: recorded \"x\", got \"y\""
            ]
        );
    }

    #[test]
    fn numbers_are_compared_by_value() {
        assert!(matches(json!(180.0), json!(180)));
        assert!(!matches(json!(1), json!("1")));
        assert!(!matches(json!(1), json!(2)));
    }

    #[test]
    fn times_are_compared_as_times() {
        // Jackson leaves out milliseconds that are zero
        assert!(matches(
            json!("2024-04-01T10:00:00Z"),
            json!("2024-04-01T10:00:00.000Z")
        ));
        assert!(matches(
            json!("2024-04-01T10:00:00.500Z"),
            json!("2024-04-01T10:00:00.5Z")
        ));
        assert!(matches(
            json!("2024-04-01T10:00:00.5Z"),
            json!("2024-04-01T10:00:00.500Z")
        ));
        assert!(matches(
            json!("2024-04-01T12:00:00+02:00"),
            json!("2024-04-01T10:00:00Z")
        ));
        assert!(!matches(
            json!("2024-04-01T10:00:00Z"),
            json!("2024-04-01T10:00:01Z")
        ));
        assert!(!matches(
            json!("2024-04-01T10:00:00.500Z"),
            json!("2024-04-01T10:00:00Z")
        ));
        assert!(!matches(json!("2024-04-01T10:00:00Z"), json!("2024-04-01")));
    }

    #[test]
    fn now_matches_a_time_of_this_run() {
        assert!(matches(json!("<now>"), json!(now_text())));
        let with_millis =
            Timestamp::from_millisecond(Timestamp::now().as_millisecond() / 1000 * 1000 + 123)
                .unwrap();
        assert!(matches(json!("<now>"), json!(with_millis.to_string())));
        assert!(
            !matches(json!("<now>"), json!("2024-04-01T10:00:00Z")),
            "long ago"
        );
        assert!(!matches(json!("<now>"), json!("not a time")));
        assert!(!matches(
            json!("<now>"),
            json!(Timestamp::now().as_second())
        ));
        assert!(!matches(json!({"t": "<now>"}), json!({})));
    }

    #[test]
    fn now_in_seconds_matches_a_number_of_this_run() {
        assert!(matches(
            json!("<now:seconds>"),
            json!(Timestamp::now().as_second())
        ));
        assert!(!matches(json!("<now:seconds>"), json!(1_700_000_000)));
        assert!(!matches(
            json!("<now:seconds>"),
            json!(Timestamp::now().as_second().to_string())
        ));
    }

    #[test]
    fn tokens_match_any_text() {
        assert!(matches(
            json!({"token": "<token>"}),
            json!({"token": "a/1/2"})
        ));
        assert!(matches(
            json!({"token": "<token:016>"}),
            json!({"token": "something-else"})
        ));
        assert!(matches(
            json!({"csrfToken": "<csrf>"}),
            json!({"csrfToken": "x"})
        ));
        assert!(!matches(json!({"token": "<token>"}), json!({"token": ""})));
        assert!(!matches(json!({"token": "<token>"}), json!({"token": 5})));
        assert!(!matches(json!({"token": "<token>"}), json!({})));
    }

    #[test]
    fn placeholders_within_text() {
        let context = context();
        assert!(matches_text(
            "<osu>/oauth/authorize?state=<state:301>&redirect_uri=<planner>/login&code_challenge=<code-challenge>&x=1",
            "http://127.0.0.1:5678/oauth/authorize?state=abc-state&redirect_uri=http://127.0.0.1:1234/login&code_challenge=Zz_9&x=1",
            &context,
        ));
        assert!(
            !matches_text(
                "<osu>/oauth/authorize?state=<state:301>",
                "http://127.0.0.1:5678/oauth/authorize?state=other",
                &context
            ),
            "the state this backend answered in that step"
        );
        assert!(!matches_text("<planner>/a", "http://elsewhere/a", &context));
        assert!(matches_text(
            "PLANNER_SESSION=<session>; Path=/; HttpOnly",
            "PLANNER_SESSION=abc123; Path=/; HttpOnly",
            &context
        ));
        assert!(matches_text(
            "from <today-30> to <today>",
            &format!("from {} to {}", context.today_minus_30, context.today),
            &context
        ));
        assert!(!matches_text("on <today>", "on 2020-01-01", &context));
    }

    #[test]
    fn text_without_placeholders_must_be_the_same() {
        let context = context();
        assert!(matches_text(
            "No static resource v2/unknown.",
            "No static resource v2/unknown.",
            &context
        ));
        assert!(
            !matches_text("a.b", "axb", &context),
            "dots are not patterns"
        );
        assert!(
            !matches_text("<b>bold</b>", "bold", &context),
            "only placeholders are placeholders"
        );
    }

    #[test]
    fn the_sets_of_the_feeds_are_sorted() {
        let mut body = json!({
            "isComplete": false,
            "users": [{"osuId": "2"}, {"osuId": "10"}, {"osuId": "1"}],
            "removed": ["b", "a"],
            "beatmaps": [{"id": "107"}, {"id": "101"}]
        });
        canonical("/v2/planner", &mut body);
        assert_eq!(
            body,
            json!({
                "isComplete": false,
                "users": [{"osuId": "1"}, {"osuId": "10"}, {"osuId": "2"}],
                "removed": ["a", "b"],
                "beatmaps": [{"id": "101"}, {"id": "107"}]
            })
        );

        let mut full = json!({"isComplete": true, "beatmaps": [{"id": "107"}, {"id": "101"}]});
        canonical("/v2/planner", &mut full);
        assert_eq!(
            full["beatmaps"][0]["id"], "107",
            "the full feed keeps the order of the backend"
        );

        let mut other = json!({"users": [{"osuId": "2"}, {"osuId": "1"}]});
        canonical("/v2/beatmap/101", &mut other);
        assert_eq!(other["users"][0]["osuId"], "2");
    }

    #[test]
    fn content_types_are_compared_as_a_browser_reads_them() {
        assert!(same_content_type(
            Some("text/plain;charset=UTF-8"),
            Some("text/plain; charset=utf-8")
        ));
        assert!(same_content_type(None, None));
        assert!(!same_content_type(
            Some("application/json"),
            Some("application/problem+json")
        ));
        assert!(!same_content_type(None, Some("text/plain")));
    }
}
