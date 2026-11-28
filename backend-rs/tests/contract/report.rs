//! The summary of a replay, in Markdown: printed by the test and written to `target/contract-report.md`.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

use super::replay::{Outcome, StepResult};

/// At most this many differences of one step are shown.
const DIFFERENCES_SHOWN: usize = 10;

pub struct Report {
    pub text: String,
    /// Steps of `passing.txt` that didn't pass, with why
    pub regressions: Vec<String>,
    /// Steps not on `passing.txt` that passed
    pub newly_passing: Vec<String>,
    /// Lines of `passing.txt` that are not a step
    pub unknown: Vec<String>,
    pub passed: usize,
}

pub fn build(
    results: &[StepResult],
    passing: &[String],
    login_failures: &BTreeMap<String, String>,
) -> Report {
    let expected: HashSet<&str> = passing.iter().map(String::as_str).collect();
    let ids: HashSet<&str> = results.iter().map(|result| result.id.as_str()).collect();
    let passed = |result: &StepResult| matches!(result.outcome, Outcome::Passed);

    let regressions: Vec<String> = results
        .iter()
        .filter(|result| expected.contains(result.id.as_str()) && !passed(result))
        .map(|result| format!("{}: {}", result.id, short_reason(&result.outcome)))
        .collect();
    let newly_passing: Vec<String> = results
        .iter()
        .filter(|result| !expected.contains(result.id.as_str()) && passed(result))
        .map(|result| result.id.clone())
        .collect();
    let unknown: Vec<String> = passing
        .iter()
        .filter(|id| !ids.contains(id.as_str()))
        .cloned()
        .collect();

    let mut totals: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    let mut unreachable_reasons: BTreeMap<&str, usize> = BTreeMap::new();
    for result in results {
        let counts = totals.entry(result.controller).or_default();
        match &result.outcome {
            Outcome::Passed => counts[0] += 1,
            Outcome::Failed(_) => counts[1] += 1,
            Outcome::Unreachable(reason) => {
                counts[2] += 1;
                *unreachable_reasons.entry(reason.as_str()).or_default() += 1;
            }
        }
    }
    let sum = |index: usize| totals.values().map(|counts| counts[index]).sum::<usize>();
    let (passed_count, failed, unreachable) = (sum(0), sum(1), sum(2));

    let mut text = String::new();
    let out = &mut text;
    let _ = writeln!(out, "# Replay of contract/\n");
    let _ = writeln!(
        out,
        "**{passed_count} of {} steps answer as recorded**, {failed} differ, {unreachable} can't be reached yet.\n",
        results.len()
    );
    let _ = writeln!(
        out,
        "| Controller | Steps | Passed | Failed | Not reachable yet |"
    );
    let _ = writeln!(out, "|---|---:|---:|---:|---:|");
    for (controller, [passed, failed, unreachable]) in &totals {
        let _ = writeln!(
            out,
            "| {controller} | {} | {passed} | {failed} | {unreachable} |",
            passed + failed + unreachable
        );
    }
    let _ = writeln!(
        out,
        "| **All** | {} | {passed_count} | {failed} | {unreachable} |",
        results.len()
    );

    if !regressions.is_empty() || !unknown.is_empty() {
        let _ = writeln!(out, "\n## Expected to pass, but didn't\n");
        let _ = writeln!(
            out,
            "These are on `tests/contract/passing.txt`, so the test fails.\n"
        );
        for regression in &regressions {
            let _ = writeln!(out, "- {regression}");
        }
        for id in &unknown {
            let _ = writeln!(
                out,
                "- {id}: on the list, but not a step of contract/recorded/"
            );
        }
    }

    if !newly_passing.is_empty() {
        let _ = writeln!(
            out,
            "\n## Newly passing: add these to tests/contract/passing.txt\n"
        );
        let _ = writeln!(out, "```");
        for id in &newly_passing {
            let _ = writeln!(out, "{id}");
        }
        let _ = writeln!(out, "```");
    }

    if !login_failures.is_empty() {
        let _ = writeln!(out, "\n## Roles that can't log in\n");
        for (role, reason) in login_failures {
            let _ = writeln!(out, "- {role}: {reason}");
        }
    }

    if !unreachable_reasons.is_empty() {
        let _ = writeln!(out, "\n## Why steps can't be reached yet\n");
        let mut reasons: Vec<_> = unreachable_reasons.into_iter().collect();
        reasons.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        for (reason, count) in reasons {
            let _ = writeln!(out, "- {count} × {reason}");
        }
    }

    let failing: Vec<&StepResult> = results
        .iter()
        .filter(|result| matches!(result.outcome, Outcome::Failed(_)))
        .collect();
    if !failing.is_empty() {
        let _ = writeln!(out, "\n## Steps that differ\n");
        for result in failing {
            let Outcome::Failed(differences) = &result.outcome else {
                continue;
            };
            let _ = writeln!(
                out,
                "### {} ({}: `{}`)\n",
                result.id, result.controller, result.request
            );
            for difference in differences.iter().take(DIFFERENCES_SHOWN) {
                let _ = writeln!(out, "- {difference}");
            }
            if differences.len() > DIFFERENCES_SHOWN {
                let _ = writeln!(
                    out,
                    "- … and {} more",
                    differences.len() - DIFFERENCES_SHOWN
                );
            }
            if result.osu_recorded != result.osu_actual {
                let _ = writeln!(
                    out,
                    "- osu! was asked (for information): recorded {:?}, got {:?}",
                    result.osu_recorded, result.osu_actual
                );
            }
            let _ = writeln!(out);
        }
    }

    Report {
        text,
        regressions,
        newly_passing,
        unknown,
        passed: passed_count,
    }
}

fn short_reason(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Passed => "passed".to_string(),
        Outcome::Unreachable(reason) => format!("not reachable: {reason}"),
        Outcome::Failed(differences) => differences
            .first()
            .map(ToString::to_string)
            .unwrap_or_else(|| "differs".to_string()),
    }
}
