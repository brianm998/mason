// SPDX-License-Identifier: GPL-3.0-or-later

//! A test that reaches the per-test limit is hung, not slow (task 1675).
//!
//! libtest prints `test <name> ... FAILED <900.2s>` (or `has been running for over N seconds`
//! and no result) for a test cut off at the limit. [`hung_tests`] names those, with the last
//! output lines of the run, so a suite's red notes say `hung: <name>` rather than leaving it
//! to a slowest-tests list. A `~ledger` re-run (`suites::ledger_run`) gives a test that hung on
//! its previous ledger re-run the short limit [`ledger_limit_s`]: a hang is already known red
//! there, and waiting out the whole limit again proves nothing.

/// How many lines of the run's output a `hung:` note carries.
pub const HUNG_TAIL_LINES: usize = 20;

/// The least a shortened ledger limit is, in seconds.
pub const LEDGER_LIMIT_FLOOR_S: u64 = 60;

/// A test that was held to the limit: its name and the last lines of the run's output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hung {
    pub name: String,
    pub tail: String,
}

impl Hung {
    /// The note a red's feedback carries: `hung: <name>` and the last 20 lines.
    pub fn note(&self) -> String {
        format!("hung: {}\n{}", self.name, self.tail)
    }
}

/// The tests of `output` (libtest's, `--report-time` style) that ran for `limit_s` seconds or
/// more, or that the run reported as running over the limit and never finished.
pub fn hung_tests(output: &str, limit_s: u64) -> Vec<Hung> {
    let tail = last_lines(output, HUNG_TAIL_LINES);
    let mut names: Vec<String> = vec![];
    let mut finished: std::collections::BTreeSet<&str> = Default::default();
    for l in output.lines() {
        let Some(rest) = l.trim().strip_prefix("test ") else {
            continue;
        };
        if let Some((name, over)) = rest.split_once(" has been running for over ") {
            let secs = over
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok());
            if secs.is_some_and(|s| s >= limit_s) && !names.iter().any(|n| n == name) {
                names.push(name.to_string());
            }
        } else if let Some((name, result)) = rest.split_once(" ... ") {
            finished.insert(name);
            if took_s(result).is_some_and(|s| s >= limit_s as f64)
                && !names.iter().any(|n| n == name)
            {
                names.push(name.to_string());
            }
        }
    }
    // A test that finished fast after a `running for over` line is not hung; one that finished
    // at or past the limit is kept by its time above.
    names.retain(|n| took_of(output, n).is_none_or(|s| s >= limit_s as f64));
    let _ = &finished;
    names
        .into_iter()
        .map(|name| Hung {
            name,
            tail: tail.clone(),
        })
        .collect()
}

/// The `<12.3s>` time of a libtest result, in seconds.
fn took_s(result: &str) -> Option<f64> {
    let start = result.rfind('<')?;
    result[start + 1..]
        .strip_suffix("s>")
        .or_else(|| result[start + 1..].trim_end().strip_suffix("s>"))?
        .parse()
        .ok()
}

/// The time test `name` finished in, when its result line carries one.
fn took_of(output: &str, name: &str) -> Option<f64> {
    output.lines().find_map(|l| {
        let rest = l.trim().strip_prefix("test ")?;
        let (n, result) = rest.split_once(" ... ")?;
        (n == name).then(|| took_s(result)).flatten()
    })
}

fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// The limit, in seconds, a `~ledger` re-run puts on a test: the suite's median test time times
/// ten, at least [`LEDGER_LIMIT_FLOOR_S`], when the test hung on its previous ledger re-run;
/// `None` (the ordinary limit) for any other test.
pub fn ledger_limit_s(hung_before: bool, suite_median_ms: u64) -> Option<u64> {
    hung_before.then(|| (suite_median_ms.saturating_mul(10) / 1000).max(LEDGER_LIMIT_FLOOR_S))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_killed_at_the_limit_is_hung_and_a_slow_one_is_not() {
        let out = "test a ... ok <3.0s>\ntest b::c ... FAILED <900.2s>\ntest d ... ok <899.0s>\n";
        let h = hung_tests(out, 900);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].name, "b::c");
        assert!(h[0].note().starts_with("hung: b::c\n"));
    }

    #[test]
    fn a_test_still_running_past_the_limit_with_no_result_is_hung() {
        let out = "test a ... ok\ntest b has been running for over 900 seconds\ntest c has been running for over 900 seconds\ntest c ... ok <901.0s>\n";
        let names: Vec<String> = hung_tests(out, 900).into_iter().map(|h| h.name).collect();
        assert_eq!(names, vec!["b".to_string(), "c".to_string()]);
        assert!(hung_tests("test a has been running for over 60 seconds\n", 900).is_empty());
    }

    #[test]
    fn the_note_carries_the_last_twenty_lines() {
        let mut out: String = (0..50).map(|i| format!("line {i}\n")).collect();
        out.push_str("test z ... FAILED <1000.0s>\n");
        let h = hung_tests(&out, 900);
        assert_eq!(h[0].tail.lines().count(), HUNG_TAIL_LINES);
        assert!(h[0].tail.ends_with("<1000.0s>"));
    }

    #[test]
    fn a_ledger_re_run_shortens_the_limit_only_for_a_test_that_hung_before() {
        assert_eq!(ledger_limit_s(false, 5_000), None);
        assert_eq!(ledger_limit_s(true, 1_000), Some(60));
        assert_eq!(ledger_limit_s(true, 30_000), Some(300));
    }
}
