// SPDX-License-Identifier: GPL-3.0-or-later

//! The optional gates from the library (Part 8): negative control,
//! assertion-weakening scan, acceptance table, and quarantine, which always
//! has an owner and an expiry.

use crate::glob;
use crate::results::{Results, Status};
use std::collections::BTreeMap;
use std::time::Duration;

// ---- negative control ------------------------------------------------------

/// Tests that exist in the change's results but not in the base's.
pub fn new_tests(head: &Results, base_names: &[String]) -> Vec<String> {
    head.names()
        .into_iter()
        .filter(|n| !base_names.contains(n))
        .collect()
}

/// New tests must fail against the old code. Returns the ones that do not:
/// a test that passes without the change tests nothing about the change.
/// `at_base` is what the suite reported when the new tests were run against
/// the old code; a new test missing from it did not run, which also proves
/// nothing, so it is reported too.
pub fn negative_control(new: &[String], at_base: &Results) -> Vec<String> {
    new.iter()
        .filter(|t| {
            !at_base
                .cases
                .iter()
                .any(|c| &c.name == *t && matches!(c.status, Status::Fail(_)))
        })
        .cloned()
        .collect()
}

// ---- a task's own tests (#2390) ----------------------------------------------

/// How many more times a failing test of the change's own is run after it passed the single
/// immediate rerun. It counts as flaky only if it passed every one of them.
pub const OWN_RERUNS: usize = 5;

/// Which of `failing` belong to the change: a test the base does not have (`base_names`, when
/// known), or one whose module path has a segment equal to the stem of a file the change adds
/// or edits (`crates/daemon/src/suites.rs` -> `suites`; `tests/it/a_b.rs` -> `a_b`). A name
/// that matches neither is not the change's, and keeps the single rerun. A name that says the
/// test never ran ([`never_ran`]) is no failure, so it is not one of them (s901866).
pub fn own_failing(
    failing: &[String],
    changed_files: &[String],
    base_names: Option<&[String]>,
) -> Vec<String> {
    let stems: Vec<&str> = changed_files
        .iter()
        .filter_map(|f| {
            let name = f.rsplit('/').next()?;
            let stem = name.rsplit_once('.').map_or(name, |x| x.0);
            (!matches!(stem, "mod" | "lib" | "main" | "")).then_some(stem)
        })
        .collect();
    failing
        .iter()
        .filter(|t| {
            let new = base_names.is_some_and(|b| !b.contains(t));
            !never_ran(t) && (new || t.split("::").any(|seg| stems.contains(&seg)))
        })
        .cloned()
        .collect()
}

/// A runner's line for something it never started (`s12 (not run: out of time; ...)`,
/// `NOT RUN s12 (...)`): neither a pass nor a failure.
pub fn never_ran(name: &str) -> bool {
    name.contains("(not run:") || name.starts_with("NOT RUN ")
}

/// [`own_failing`] for the exit-script runner. A script's line can carry a note after its id
/// (`s12 (over 900 s)`), so it is compared by id: it is the change's only when the change adds or
/// edits `scripts/exit/sN.sh`. A line that names no script (`select-exit-scripts`) is judged by
/// [`own_failing`].
pub fn own_failing_scripts(
    failing: &[String],
    changed_files: &[String],
    base_names: Option<&[String]>,
) -> Vec<String> {
    let other = own_failing(failing, changed_files, base_names);
    failing
        .iter()
        .filter(|t| {
            let id = t.split_whitespace().next().unwrap_or("");
            let script = id
                .strip_prefix('s')
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
            if !script {
                return other.contains(t);
            }
            let file = format!("scripts/exit/{id}.sh");
            !never_ran(t) && changed_files.contains(&file)
        })
        .cloned()
        .collect()
}

// ---- repeating new tests ---------------------------------------------------

/// A change that adds more new tests than this is a bulk change: none of them is repeated.
pub const REPEAT_MAX_TESTS: usize = 200;

/// How long the repetitions of one test step may run in all.
pub const REPEAT_CEILING: Duration = Duration::from_secs(600);

/// How many times a new test that took `ms` in the suite's own run is run again: the longer it
/// takes, the fewer times. `None` for a test slower than five minutes, and for one whose time
/// is not known, since nothing bounds what repeating it would cost.
pub fn repeat_count(ms: Option<u64>) -> Option<u32> {
    match ms? {
        0..=5_000 => Some(10),
        5_001..=10_000 => Some(5),
        10_001..=30_000 => Some(3),
        30_001..=300_000 => Some(2),
        _ => None,
    }
}

/// Which new tests are repeated, and how many times.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepeatPlan<K> {
    /// `(test, repetitions)`.
    pub runs: Vec<(K, u32)>,
    /// Tests with no repetitions: too slow, or with no recorded duration.
    pub excluded: Vec<K>,
    /// More than [`REPEAT_MAX_TESTS`] new tests: nothing is repeated.
    pub bulk: bool,
}

/// Plan the repetitions of `new`, each with the duration the suite's run recorded for it.
pub fn plan_repeats<K: Clone>(new: &[(K, Option<u64>)]) -> RepeatPlan<K> {
    let mut plan = RepeatPlan {
        runs: vec![],
        excluded: vec![],
        bulk: new.len() > REPEAT_MAX_TESTS,
    };
    if plan.bulk {
        return plan;
    }
    for (test, ms) in new {
        match repeat_count(*ms) {
            Some(n) => plan.runs.push((test.clone(), n)),
            None => plan.excluded.push(test.clone()),
        }
    }
    plan
}

/// What the repetitions of one suite's new tests say so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Repeated {
    /// Tests that failed a repetition, with the first one (counted from 1) they failed.
    pub flaky: Vec<(String, u32)>,
    /// Tests that failed none but did not run every repetition owed them: no evidence either way.
    pub unfinished: Vec<String>,
}

/// The tests still owed repetition `rep` (counted from 0): those planned for more than `rep`
/// that have not failed one yet.
pub fn owed(runs: &[(String, u32)], reps: &[Results], rep: u32) -> Vec<String> {
    runs.iter()
        .filter(|(t, n)| *n > rep && first_failed(reps, t).is_none())
        .map(|(t, _)| t.clone())
        .collect()
}

fn first_failed(reps: &[Results], test: &str) -> Option<u32> {
    reps.iter()
        .position(|r| {
            r.cases
                .iter()
                .any(|c| c.name == test && matches!(c.status, Status::Fail(_)))
        })
        .map(|i| i as u32 + 1)
}

/// Judge the repetitions. The suite's own run passed every test in `runs`, so one that fails
/// any repetition is flaky. A test missing from a repetition's results, or skipped in it, did
/// not run: that is never a failure and never a pass.
pub fn repeated(runs: &[(String, u32)], reps: &[Results]) -> Repeated {
    let mut out = Repeated::default();
    for (test, n) in runs {
        if let Some(at) = first_failed(reps, test) {
            out.flaky.push((test.clone(), at));
            continue;
        }
        let passed = reps
            .iter()
            .filter(|r| {
                r.cases
                    .iter()
                    .any(|c| &c.name == test && c.status == Status::Pass)
            })
            .count();
        if passed < *n as usize {
            out.unfinished.push(test.clone());
        }
    }
    out
}

// ---- assertion-weakening scan ----------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Weakening {
    pub file: String,
    pub what: String,
}

const ASSERTION: &[&str] = &[
    "assert",
    "expect(",
    "#expect",
    "XCTAssert",
    "XCTFail",
    "should.",
    ".should",
    "require(",
    "verify(",
    "toEqual",
    "toBe(",
    "toThrow",
];

const DISABLING: &[&str] = &[
    "#[ignore",
    "@Ignore",
    "@Disabled",
    "@pytest.mark.skip",
    "pytest.skip(",
    "pytest.mark.xfail",
    ".skip(",
    "xit(",
    "xdescribe(",
    "t.Skip(",
    "XCTSkip",
    "assert!(true)",
    "assertTrue(true)",
    "assert True",
    "expect(true)",
];

fn is_assertion(l: &str) -> bool {
    ASSERTION.iter().any(|a| l.contains(a))
}

/// Whether a path looks like a test file: one of the suite's `test_paths`
/// globs, or a path with `test` or `spec` in it.
pub fn is_test_path(path: &str, test_paths: &[String]) -> bool {
    if !test_paths.is_empty() {
        return test_paths.iter().any(|g| glob::matches(g, path));
    }
    let p = path.to_lowercase();
    p.contains("test") || p.contains("spec")
}

/// Look at a unified diff for assertions removed or tests disabled in test
/// files. A removed assertion is only a finding when the file gains fewer
/// assertions than it loses.
pub fn weakening(diff: &str, test_paths: &[String]) -> Vec<Weakening> {
    let mut out = vec![];
    let mut file = String::new();
    let (mut removed, mut added) = (0usize, 0usize);
    let flush = |file: &str, removed: usize, added: usize, out: &mut Vec<Weakening>| {
        if !file.is_empty() && removed > added {
            out.push(Weakening {
                file: file.to_string(),
                what: format!("removes {} assertion(s) and adds {added}", removed),
            });
        }
    };
    for l in diff.lines() {
        if let Some(p) = l.strip_prefix("+++ b/") {
            flush(&file, removed, added, &mut out);
            file = p.to_string();
            (removed, added) = (0, 0);
            continue;
        }
        if l.starts_with("+++ ") || l.starts_with("--- ") {
            continue;
        }
        if file.is_empty() || !is_test_path(&file, test_paths) {
            continue;
        }
        if let Some(body) = l.strip_prefix('-') {
            if is_assertion(body) {
                removed += 1;
            }
        } else if let Some(body) = l.strip_prefix('+') {
            if is_assertion(body) {
                added += 1;
            }
            if let Some(d) = DISABLING.iter().find(|d| body.contains(**d)) {
                out.push(Weakening {
                    file: file.clone(),
                    what: format!("adds `{d}`"),
                });
            }
        }
    }
    flush(&file, removed, added, &mut out);
    out
}

/// A change that weakens assertions must say so: its explanation has to
/// mention assertions and be more than a few words.
pub fn explains_weakening(explanation: &str) -> bool {
    explanation.to_lowercase().contains("assert") && explanation.split_whitespace().count() >= 6
}

// ---- acceptance table ------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gap {
    /// No test is named for this criterion.
    Unmapped(String),
    /// A named test did not run.
    Missing { criterion: String, test: String },
    /// A named test ran and did not pass.
    NotPassing { criterion: String, test: String },
}

/// Read `{"criterion": ["test name", ...]}`.
pub fn parse_acceptance(text: &str) -> Result<BTreeMap<String, Vec<String>>, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("not a JSON object: {e}"))?;
    let obj = v.as_object().ok_or("expected a JSON object")?;
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let tests = v
            .as_array()
            .ok_or_else(|| format!("`{k}` must list test names"))?
            .iter()
            .map(|t| {
                t.as_str()
                    .map(String::from)
                    .ok_or_else(|| format!("`{k}` must list test names"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        out.insert(k.clone(), tests);
    }
    Ok(out)
}

/// Each criterion in the plan needs a test that ran and passed.
pub fn acceptance_table(
    criteria: &[String],
    mapping: &BTreeMap<String, Vec<String>>,
    results: &Results,
) -> Vec<Gap> {
    let mut gaps = vec![];
    for c in criteria {
        let tests = mapping.get(c).filter(|t| !t.is_empty());
        let Some(tests) = tests else {
            gaps.push(Gap::Unmapped(c.clone()));
            continue;
        };
        for t in tests {
            match results.cases.iter().find(|r| &r.name == t) {
                None => gaps.push(Gap::Missing {
                    criterion: c.clone(),
                    test: t.clone(),
                }),
                Some(r) if r.status != Status::Pass => gaps.push(Gap::NotPassing {
                    criterion: c.clone(),
                    test: t.clone(),
                }),
                Some(_) => {}
            }
        }
    }
    gaps
}

// ---- quarantine ------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quarantine {
    pub suite: String,
    pub test: String,
    pub owner: String,
    pub expires_at_ms: u64,
    pub reason: String,
}

/// Quarantine is never open-ended: it needs an owner and a future expiry no
/// more than `max_days` away.
pub fn check_quarantine(q: &Quarantine, now_ms: u64, max_days: u64) -> Result<(), String> {
    if q.owner.trim().is_empty() {
        return Err("a quarantine needs an owner".into());
    }
    if q.expires_at_ms <= now_ms {
        return Err("a quarantine needs an expiry in the future".into());
    }
    if q.expires_at_ms > now_ms + max_days * 86_400_000 {
        return Err(format!("a quarantine may last at most {max_days} days"));
    }
    Ok(())
}

/// A ledger entry that is not an owner's quarantine has no expiry, because a run that
/// proves the test green lifts it; it needs a fix task, or to be `exhausted` (no fix could
/// be filed, shown to the owner). An owner's quarantine keeps [`check_quarantine`].
pub fn check_ledger_source(source: &str, fix_task: Option<u64>) -> Result<(), String> {
    match (source, fix_task) {
        ("owner", _) => Err("an owner's quarantine goes through check_quarantine".into()),
        ("base", _) | ("exhausted", _) => Ok(()),
        (other, _) => Err(format!("unknown ledger source `{other}`")),
    }
}

/// Is `name` something a parser could report as one test's name, rather than a line of
/// source or prose picked out of the output? The ledger takes only these.
pub fn is_test_name(name: &str) -> bool {
    let n = name.trim();
    if n.is_empty() || n != name || n.len() > 300 || n.chars().any(|c| c.is_control()) {
        return false;
    }
    if n.contains([';', '{', '}']) || n.contains(" = ") || n.contains("://") {
        return false;
    }
    let first = n.split_whitespace().next().unwrap_or("");
    !matches!(
        first,
        "let" | "var" | "func" | "import" | "if" | "guard" | "return" | "class" | "struct"
    )
}

pub fn active(entries: &[Quarantine], suite: &str, now_ms: u64) -> Vec<String> {
    entries
        .iter()
        .filter(|q| q.suite == suite && q.expires_at_ms > now_ms)
        .map(|q| q.test.clone())
        .collect()
}

/// Tests that flaked at least `threshold` times within `window_ms`: candidates
/// for quarantine. `log` is `(suite, test, at_ms)`.
pub fn quarantine_candidates(
    log: &[(String, String, u64)],
    now_ms: u64,
    window_ms: u64,
    threshold: usize,
) -> Vec<(String, String)> {
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (s, t, at) in log {
        if now_ms.saturating_sub(*at) <= window_ms {
            *counts.entry((s.clone(), t.clone())).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(_, n)| *n >= threshold)
        .map(|(k, _)| k)
        .collect()
}

#[cfg(test)]
mod tests {
    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_test_that_never_ran_is_not_the_changes_own_failure() {
        let failing = strings(&[
            "s90 (not run: out of time; run the check again to continue)",
            "NOT RUN s91 (over 9 s)",
            "added",
        ]);
        let base = strings(&["s90", "s91"]);
        assert_eq!(
            super::own_failing(&failing, &[], Some(&base)),
            strings(&["added"])
        );
        let files = strings(&["scripts/exit/s90.sh"]);
        assert!(super::own_failing_scripts(&failing[..1], &files, Some(&base)).is_empty());
    }

    #[test]
    fn exit_scripts_are_own_by_id_only_when_the_change_touches_them() {
        let failing = strings(&[
            "s12 (over 900 s)",
            "s13",
            "s14 (over 900 s)",
            "select-exit-scripts",
        ]);
        // s13 is old but not in the base run's names (the base ran a selection).
        let base = strings(&["s12", "s14"]);
        let files = strings(&["scripts/exit/s14.sh"]);
        assert_eq!(
            super::own_failing_scripts(&failing, &files, Some(&base)),
            strings(&["s14 (over 900 s)", "select-exit-scripts"])
        );
        // The change's own script is own with no base names at all.
        assert_eq!(
            super::own_failing_scripts(&failing[2..3], &files, None),
            strings(&["s14 (over 900 s)"])
        );
    }

    #[test]
    fn own_failing_takes_new_tests_and_tests_of_changed_files() {
        let f = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let failing = f(&["suites::tests::a", "other::tests::b", "brand_new"]);
        let files = f(&["crates/daemon/src/suites.rs", "crates/daemon/src/lib.rs"]);
        let base = f(&["suites::tests::a", "other::tests::b"]);
        assert_eq!(
            super::own_failing(&failing, &files, Some(&base)),
            f(&["suites::tests::a", "brand_new"])
        );
        // No baseline known: only the file stems decide.
        assert_eq!(
            super::own_failing(&failing, &files, None),
            f(&["suites::tests::a"])
        );
        assert!(super::own_failing(&failing, &[], Some(&base)).len() == 1);
    }

    use super::*;
    use crate::results::Case;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn a_new_test_that_passes_without_the_change_is_caught() {
        let head = Results::new(vec![
            Case::pass("old"),
            Case::pass("new_a"),
            Case::pass("new_b"),
        ]);
        let new = new_tests(&head, &s(&["old"]));
        assert_eq!(new, s(&["new_a", "new_b"]));
        let at_base = Results::new(vec![
            Case::fail("new_a", "no such function"),
            Case::pass("new_b"),
        ]);
        assert_eq!(negative_control(&new, &at_base), s(&["new_b"]));
        // Missing at base did not run: also not proof.
        assert_eq!(negative_control(&s(&["ghost"]), &at_base), s(&["ghost"]));
        assert!(negative_control(&s(&["new_a"]), &at_base).is_empty());
    }

    #[test]
    fn repetitions_follow_the_duration_table() {
        for (ms, n) in [
            (0, Some(10)),
            (5_000, Some(10)),
            (5_001, Some(5)),
            (10_000, Some(5)),
            (10_001, Some(3)),
            (30_000, Some(3)),
            (30_001, Some(2)),
            (300_000, Some(2)),
            (300_001, None),
        ] {
            assert_eq!(repeat_count(Some(ms)), n, "{ms} ms");
        }
        assert_eq!(repeat_count(None), None);
    }

    #[test]
    fn a_bulk_change_is_not_repeated_and_slow_or_untimed_tests_are_excluded() {
        let many: Vec<(usize, Option<u64>)> = (0..200).map(|i| (i, Some(1))).collect();
        let p = plan_repeats(&many);
        assert!(!p.bulk);
        assert_eq!(p.runs.len(), 200);
        let more: Vec<(usize, Option<u64>)> = (0..201).map(|i| (i, Some(1))).collect();
        let p = plan_repeats(&more);
        assert!(p.bulk);
        assert!(p.runs.is_empty() && p.excluded.is_empty());
        let p = plan_repeats(&[("a", Some(7_000)), ("b", Some(400_000)), ("c", None)]);
        assert_eq!(p.runs, vec![("a", 5)]);
        assert_eq!(p.excluded, vec!["b", "c"]);
    }

    #[test]
    fn a_failed_repetition_is_flaky_and_an_unfinished_one_is_no_evidence() {
        let runs = vec![("flaky".to_string(), 3), ("stable".to_string(), 3)];
        let ok = || Results::new(vec![Case::pass("flaky"), Case::pass("stable")]);
        let red = Results::new(vec![Case::fail("flaky", "x"), Case::pass("stable")]);
        assert_eq!(owed(&runs, &[], 0), s(&["flaky", "stable"]));
        let reps = vec![ok(), ok(), red];
        let r = repeated(&runs, &reps);
        assert_eq!(r.flaky, vec![("flaky".to_string(), 3)]);
        assert!(r.unfinished.is_empty(), "{r:?}");
        // One failed: it is owed nothing more.
        assert_eq!(owed(&runs, &reps[2..], 1), s(&["stable"]));
        assert!(owed(&runs, &[], 3).is_empty());
        // A stable test run every time it was owed passes.
        let r = repeated(&runs, &[ok(), ok(), ok()]);
        assert_eq!(r, Repeated::default());
        // Stopped after one repetition, or a test the filter did not run or skipped: never red.
        let r = repeated(&runs, &[ok()]);
        assert!(r.flaky.is_empty(), "{r:?}");
        assert_eq!(r.unfinished, s(&["flaky", "stable"]));
        let partial = Results::new(vec![Case::skip("flaky")]);
        let r = repeated(&runs, &[partial.clone(), partial.clone(), partial]);
        assert!(r.flaky.is_empty(), "{r:?}");
        assert_eq!(r.unfinished, s(&["flaky", "stable"]));
    }

    const DIFF: &str = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,3 @@
-assert_eq!(1, 1);
+assert_eq!(2, 2);
diff --git a/tests/calc_test.py b/tests/calc_test.py
--- a/tests/calc_test.py
+++ b/tests/calc_test.py
@@ -1,6 +1,4 @@
-    assert add(1, 2) == 3
-    assert add(2, 2) == 4
-    assert sub(2, 1) == 1
+    assert add(1, 2) == 3
+@pytest.mark.skip
";

    #[test]
    fn removed_assertions_and_disabled_tests_are_found_in_test_files_only() {
        let f = weakening(DIFF, &[]);
        assert_eq!(f.len(), 2, "{f:?}");
        assert!(f.iter().all(|w| w.file == "tests/calc_test.py"));
        assert!(f
            .iter()
            .any(|w| w.what.contains("removes 3 assertion(s) and adds 1")));
        assert!(f.iter().any(|w| w.what.contains("@pytest.mark.skip")));
        // `src/lib.rs` changed an assertion but is not a test file here.
        let only_src = weakening(DIFF, &s(&["src/**"]));
        assert_eq!(
            only_src.len(),
            0,
            "{only_src:?}: the declared test paths win"
        );
        // Replacing an assertion with an assertion is fine.
        let same = "+++ b/t/a_test.rs\n-assert!(a);\n+assert!(b);\n";
        assert!(weakening(same, &[]).is_empty());
    }

    #[test]
    fn a_weakening_must_explain_itself() {
        assert!(!explains_weakening("fixed it"));
        assert!(!explains_weakening(
            "this change makes the code faster and nicer overall"
        ));
        assert!(explains_weakening(
            "Loosened the assertion on the timestamp because the clock is not exact"
        ));
    }

    #[test]
    fn the_acceptance_table_wants_evidence_for_every_criterion() {
        let r = Results::new(vec![
            Case::pass("t1"),
            Case::fail("t2", "x"),
            Case::skip("t3"),
        ]);
        let m =
            parse_acceptance(r#"{"a": ["t1"], "b": ["t2"], "c": ["t3"], "d": ["nope"], "e": []}"#)
                .unwrap();
        let crit = s(&["a", "b", "c", "d", "e", "f"]);
        let gaps = acceptance_table(&crit, &m, &r);
        assert_eq!(
            gaps,
            vec![
                Gap::NotPassing {
                    criterion: "b".into(),
                    test: "t2".into()
                },
                Gap::NotPassing {
                    criterion: "c".into(),
                    test: "t3".into()
                },
                Gap::Missing {
                    criterion: "d".into(),
                    test: "nope".into()
                },
                Gap::Unmapped("e".into()),
                Gap::Unmapped("f".into()),
            ]
        );
        assert!(parse_acceptance("[1]").is_err());
        assert!(parse_acceptance(r#"{"a": "t1"}"#).is_err());
    }

    #[test]
    fn quarantine_always_has_an_owner_and_an_expiry() {
        let day = 86_400_000;
        let q = |owner: &str, exp: u64| Quarantine {
            suite: "unit".into(),
            test: "t".into(),
            owner: owner.into(),
            expires_at_ms: exp,
            reason: "flaky".into(),
        };
        assert!(check_quarantine(&q("brian", 10 * day), 0, 30).is_ok());
        assert!(check_quarantine(&q("", 10 * day), 0, 30).is_err());
        assert!(check_quarantine(&q("brian", 0), 0, 30).is_err());
        assert!(check_quarantine(&q("brian", 31 * day), 0, 30).is_err());
        let list = [q("b", 5), q("b", 50)];
        assert_eq!(active(&list, "unit", 10), s(&["t"]));
        assert!(active(&list, "unit", 60).is_empty());
        assert!(active(&list, "other", 10).is_empty());
    }

    #[test]
    fn only_test_names_enter_the_ledger() {
        assert!(is_test_name("a::b::c"));
        assert!(is_test_name("Suite.testThing()"));
        assert!(is_test_name("tests/x.py::test_y[1-2]"));
        assert!(!is_test_name(
            "let status = asset.statusOfValue(forKey: \"x\")"
        ));
        assert!(!is_test_name("  padded"));
        assert!(!is_test_name(""));
        assert!(!is_test_name("a\nb"));
        assert!(check_ledger_source("base", Some(3)).is_ok());
        assert!(check_ledger_source("owner", None).is_err());
        assert!(check_ledger_source("x", None).is_err());
    }

    #[test]
    fn repeated_flakes_become_quarantine_candidates() {
        let log: Vec<(String, String, u64)> = vec![
            ("u".into(), "a".into(), 100),
            ("u".into(), "a".into(), 200),
            ("u".into(), "a".into(), 300),
            ("u".into(), "b".into(), 300),
            ("u".into(), "a".into(), 1),
        ];
        assert_eq!(
            quarantine_candidates(&log, 400, 350, 3),
            vec![("u".to_string(), "a".to_string())]
        );
        assert!(quarantine_candidates(&log, 400, 150, 3).is_empty());
    }
}
