// SPDX-License-Identifier: GPL-3.0-or-later

//! Verdicts proven from output (Part 8).
//!
//! Green requires proof. A run is green only if its parser found at least one
//! executed test, at least the suite's minimum, and no failure, and the
//! command's own exit status agrees. Red is classified before anyone is
//! blamed. The closing verdict of a task ranks worst-first.

use crate::basered::normalise;
use crate::model::Signature;
use crate::results::Results;
use regex::Regex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Green,
    /// Nothing failed, and nothing was proven either: fewer tests ran than
    /// required (and never fewer than one). This is red.
    Vacuous {
        executed: usize,
        needed: usize,
    },
    Red {
        failures: Vec<String>,
        why: String,
        /// What the named failures do not explain ([`Results::unexplained`]). A red with any
        /// is never closed as flaky, base-red or quarantined (#3979).
        unexplained: Vec<String>,
    },
}

impl Verdict {
    pub fn is_green(&self) -> bool {
        matches!(self, Verdict::Green)
    }
}

/// Judge one run. `exit` is the command's exit status, if it is known (a
/// results file read after the fact has none).
pub fn judge(results: &Results, min_tests: u32, exit: Option<i32>) -> Verdict {
    let needed = (min_tests as usize).max(1);
    let failures = results.failed_names();
    if !failures.is_empty() {
        let why = format!("{} failing", failures.len());
        return Verdict::Red {
            failures,
            why,
            unexplained: results.unexplained(),
        };
    }
    // Tests that starved for a test world did not run: the run proved less than it was asked to,
    // and its exit status is explained by them. Never a red by itself (the hung holder is its
    // own failed case); the caller reruns it.
    if !results.starved.is_empty() {
        return Verdict::Vacuous {
            executed: results.executed(),
            needed: results.executed() + results.starved.len(),
        };
    }
    if let Some(code) = exit.filter(|c| *c != 0) {
        let why = if results.executed() == 0 {
            format!("exited with status {code} and no test results were found")
        } else {
            format!("exited with status {code} although no test was reported failing")
        };
        return Verdict::Red {
            failures: vec![],
            why,
            unexplained: results.unexplained(),
        };
    }
    if results.executed() < needed {
        return Verdict::Vacuous {
            executed: results.executed(),
            needed,
        };
    }
    Verdict::Green
}

/// Why a red is red. Only `Product` is the task's fault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RedClass {
    /// Matches a signature of the machine's fault (no device, an expired
    /// certificate). Becomes a wait plus an alert, charged to no task.
    Environmental { signature: String, advice: String },
    /// Every failure passed on an immediate rerun. Logged, and counts toward
    /// quarantine.
    Flaky { tests: Vec<String> },
    /// Every failure is also failing at the merge base. Excused.
    Baseline { tests: Vec<String> },
    /// Every failure is quarantined (with an owner and an unexpired date).
    Quarantined { tests: Vec<String> },
    /// Sent back to development. `excused` and `flaky` name failures that were
    /// set aside and are not the task's problem.
    Product {
        tests: Vec<String>,
        excused: Vec<String>,
        flaky: Vec<String>,
        /// Tests that also fail at the base, but not the way the base fails them: `(test, error
        /// at the base, error here)`. They are in `tests`; this says why they were not excused.
        changed: Vec<(String, String, String)>,
    },
}

pub struct Inputs<'a> {
    /// What failed.
    pub failing: &'a [String],
    /// The run's output, for signatures.
    pub output: &'a str,
    pub signatures: &'a [Signature],
    /// What still failed on an immediate rerun of the failing tests, if one
    /// was done.
    pub rerun_failing: Option<&'a [String]>,
    /// What fails at the merge base, if it was checked: each test with its first error (empty
    /// when none was recorded; such a test matches by name).
    pub baseline_failing: Option<&'a [(String, String)]>,
    /// How each failing test failed here: `(test, first error)`. A test with no entry has no
    /// error read.
    pub failing_errors: &'a [(String, String)],
    /// Failures excused by an unexpired quarantine.
    pub quarantined: &'a [String],
    /// Tests of the change's own that are not yet shown stable (#2390): one that failed and
    /// then passed the single immediate rerun is not `Flaky` but stays failing, for the caller
    /// to repeat. The caller leaves a test out once it passed every repetition.
    pub own_selected: &'a [String],
    /// The run finished by itself. A run that was cut off (the runner's limit, our own timeout, a
    /// stall) never reached most of its tests, so its failures being base-red, quarantined or
    /// flaky says nothing about the rest: such a run is never classed `Baseline`, `Quarantined`
    /// or `Flaky`, and stays a `Product` red (with those failures listed as set aside).
    pub finished: bool,
}

/// Classify a red, in the order that avoids blaming the task for what is not
/// its doing: the machine's fault first, then quarantine, then flakiness, then
/// the baseline, and only then the product.
pub fn classify(i: &Inputs) -> RedClass {
    for s in i.signatures {
        if Regex::new(&s.pattern).is_ok_and(|r| r.is_match(i.output)) {
            return RedClass::Environmental {
                signature: s.name.clone(),
                advice: s.advice.clone(),
            };
        }
    }
    let mut left: Vec<String> = i.failing.to_vec();
    let mut excused: Vec<String> = vec![];
    let mut flaky: Vec<String> = vec![];
    let mut changed: Vec<(String, String, String)> = vec![];

    let (q, rest): (Vec<_>, Vec<_>) = left
        .iter()
        .cloned()
        .partition(|t| i.quarantined.contains(t));
    if !q.is_empty() {
        if rest.is_empty() && i.finished {
            return RedClass::Quarantined { tests: q };
        }
        excused.extend(q);
        left = rest;
    }

    if let Some(again) = i.rerun_failing {
        let (still, passed): (Vec<_>, Vec<_>) = left
            .iter()
            .cloned()
            .partition(|t| again.contains(t) || i.own_selected.contains(t));
        if !passed.is_empty() {
            if still.is_empty() && i.finished {
                return RedClass::Flaky { tests: passed };
            }
            flaky = passed;
            left = still;
        }
    }

    if let Some(base) = i.baseline_failing {
        let mut old: Vec<String> = vec![];
        let mut new: Vec<String> = vec![];
        for t in &left {
            let here = i
                .failing_errors
                .iter()
                .find(|(n, _)| n == t)
                .map_or("", |(_, e)| e.as_str());
            match base.iter().find(|(n, _)| n == t) {
                None => new.push(t.clone()),
                // Nothing recorded at the base: by name, until the entry is renewed with an error.
                Some((_, e)) if e.is_empty() => old.push(t.clone()),
                Some((_, e)) => {
                    let (b, h) = (normalise(e), normalise(here));
                    if !b.is_empty() && b == h {
                        old.push(t.clone());
                    } else {
                        changed.push((t.clone(), e.clone(), here.to_string()));
                        new.push(t.clone());
                    }
                }
            }
        }
        if !old.is_empty() {
            if new.is_empty() && i.finished {
                return RedClass::Baseline { tests: old };
            }
            excused.extend(old);
            left = new;
        }
    }

    RedClass::Product {
        tests: left,
        excused,
        flaky,
        changed,
    }
}

/// How one suite turned out for one task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuiteOutcome {
    /// Green with proof.
    Proven,
    /// Green evidence already existed for this exact tree.
    Reused,
    /// Not selected for this change (the impact map said so).
    NotSelected,
    /// Passed, but only on a rerun.
    Flaky,
    /// Failures excused as baseline or quarantined.
    Excused,
    /// Every test that still failed is in a `warn` test group: it passes with a warning.
    Warned,
    /// Force-skipped. A debt was recorded.
    Skipped,
    /// No runner took it in time, or GitHub failed: no verdict, the landing tier decides it.
    LeftToLanding,
    /// Ran but proved nothing.
    Vacuous,
    /// The machine's fault; no verdict was reached.
    Environmental,
    /// Red, and the task's.
    Failed,
}

/// The closing verdict of a task, worst first. `Ord` follows the ranking, so
/// the worst of several is their `min`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Closing {
    /// Something that should have proven the change did not: a suite ran and
    /// proved nothing, or could not run for reasons outside the task.
    Unproven,
    /// Green, but with something set aside: a skipped suite (a debt), an
    /// excused failure, a flaky pass.
    Unverified,
    /// No suite was selected for the change at all.
    Untested,
    /// Every selected suite is green with proof, and nothing was set aside.
    Verified,
}

impl Closing {
    pub fn name(self) -> &'static str {
        match self {
            Closing::Unproven => "unproven",
            Closing::Unverified => "unverified",
            Closing::Untested => "untested",
            Closing::Verified => "verified",
        }
    }

    pub fn from_name(s: &str) -> Option<Closing> {
        [
            Closing::Unproven,
            Closing::Unverified,
            Closing::Untested,
            Closing::Verified,
        ]
        .into_iter()
        .find(|c| c.name() == s)
    }
}

impl SuiteOutcome {
    fn closing(&self) -> Option<Closing> {
        match self {
            SuiteOutcome::Proven | SuiteOutcome::Reused => Some(Closing::Verified),
            SuiteOutcome::NotSelected => None,
            SuiteOutcome::Flaky
            | SuiteOutcome::Excused
            | SuiteOutcome::Warned
            | SuiteOutcome::Skipped
            | SuiteOutcome::LeftToLanding => Some(Closing::Unverified),
            SuiteOutcome::Vacuous | SuiteOutcome::Environmental | SuiteOutcome::Failed => {
                Some(Closing::Unproven)
            }
        }
    }

    pub fn describe(&self) -> &'static str {
        match self {
            SuiteOutcome::Proven => "green, with proof",
            SuiteOutcome::Reused => "green (evidence for this exact tree)",
            SuiteOutcome::NotSelected => "not selected for this change",
            SuiteOutcome::Flaky => "passed only on a rerun",
            SuiteOutcome::Excused => "failures excused (baseline or quarantine)",
            SuiteOutcome::Warned => "warning: long tests failed",
            SuiteOutcome::Skipped => "skipped by force, a debt was recorded",
            SuiteOutcome::LeftToLanding => "left to landing, no verdict",
            SuiteOutcome::Vacuous => "ran but proved nothing",
            SuiteOutcome::Environmental => "could not run: the environment's fault",
            SuiteOutcome::Failed => "red",
        }
    }
}

/// The closing verdict of a set of suite outcomes, and the note that says why.
pub fn closing(outcomes: &[(String, SuiteOutcome)]) -> (Closing, String) {
    let ranked: Vec<Closing> = outcomes.iter().filter_map(|(_, o)| o.closing()).collect();
    let verdict = ranked.into_iter().min().unwrap_or(Closing::Untested);
    let note = if outcomes.is_empty() {
        "no suite is bound to this step".to_string()
    } else {
        outcomes
            .iter()
            .map(|(s, o)| format!("{s}: {}", o.describe()))
            .collect::<Vec<_>>()
            .join("; ")
    };
    (verdict, format!("{}: {note}", verdict.name()))
}

/// A green result remembered per tree hash and suite, so identical code never
/// tests twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub tree: String,
    pub suite: String,
    pub executed: usize,
    pub passed: usize,
    pub at_ms: u64,
    pub task: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::Case;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn credited_passes_are_never_executed_tests() {
        // `NONE` matches no pass_regex: no case at all.
        assert_eq!(
            judge(&Results::new(vec![]), 1, Some(0)),
            Verdict::Vacuous {
                executed: 0,
                needed: 1
            }
        );
        // Only credited cases: not green.
        let credited: Vec<Case> = (1..=3)
            .map(|i| Case::pass(format!("s{i} (cached)")).credited())
            .collect();
        let r = Results::new(credited.clone());
        assert_eq!((r.executed(), r.passed(), r.credited()), (0, 0, 3));
        assert!(!judge(&r, 1, Some(0)).is_green());
        // One executed plus five credited with min_tests = 2.
        let mut cases = credited;
        cases.extend((4..=5).map(|i| Case::pass(format!("s{i} (cached)")).credited()));
        cases.push(Case::pass("s9"));
        let r = Results::new(cases);
        assert_eq!(
            judge(&r, 2, Some(0)),
            Verdict::Vacuous {
                executed: 1,
                needed: 2
            }
        );
        assert!(judge(&r, 1, Some(0)).is_green());
    }

    #[test]
    fn a_killed_executable_beside_a_named_failure_is_kept_with_the_red() {
        let mut suite = crate::Suite::new("cargo", "x", crate::ParserKind::Regex);
        suite.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
        suite.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
        let parsed = |out: &str| crate::parse::parse(suite.parser, out, &suite).unwrap();
        let other = "     Running unittests src/lib.rs (target/debug/deps/a-1)\n\n\
                     running 1 test\ntest racy ... FAILED\n\n\
                     test result: FAILED. 0 passed; 1 failed\n\
                     error: test failed, to rerun pass `-p a --lib` (exit status 101)\n";
        let killed = "     Running tests/it/main.rs (target/debug/deps/it-2)\n\n\
                      running 2 tests\ntest quick ... ok\n\
                      test hung has been running for over 60 seconds\n\
                      (timed out after 1500 s)\n\
                      error: test failed, to rerun pass `-p a --test it` (exit status 124)\n";
        let r = parsed(&format!("{killed}{other}"));
        match judge(&r, 1, Some(1)) {
            Verdict::Red {
                failures,
                unexplained,
                ..
            } => {
                assert_eq!(failures, names(&["racy"]));
                assert_eq!(
                    unexplained,
                    names(&[
                        "`-p a --test it` ended with exit status 124",
                        "`it-2` printed no `test result:` line",
                    ])
                );
            }
            v => panic!("{v:?}"),
        }
        assert_eq!(r.not_finished(), names(&["hung"]));
        // A failed test alone explains itself, also with what it printed quoting a header.
        let quoted = other.replace(
            "test result",
            "---- racy stdout ----\n     Running tests/q.rs (q-3)\nrunning 1 test\n\n\
             failures:\n    racy\n\ntest result",
        );
        assert!(parsed(&quoted).unexplained().is_empty());
        // A signal is read from cargo's own `Caused by` line.
        let signalled =
            "  process didn't exit successfully: `/t/deps/it-2 -q` (signal: 9, SIGKILL: kill)\n";
        assert_eq!(
            parsed(signalled).unexplained(),
            names(&["`it-2` ended with signal 9"])
        );
    }

    #[test]
    fn green_needs_proof() {
        let ran = Results::new(vec![Case::pass("a"), Case::pass("b")]);
        assert_eq!(judge(&ran, 2, Some(0)), Verdict::Green);
        assert_eq!(judge(&ran, 1, None), Verdict::Green);
        // Fewer than the minimum.
        assert_eq!(
            judge(&ran, 3, Some(0)),
            Verdict::Vacuous {
                executed: 2,
                needed: 3
            }
        );
        // Skipped tests prove nothing.
        let skipped = Results::new(vec![Case::skip("a"), Case::skip("b")]);
        assert!(matches!(
            judge(&skipped, 1, Some(0)),
            Verdict::Vacuous { executed: 0, .. }
        ));
        // Nothing at all, even with a minimum of zero.
        assert!(matches!(
            judge(&Results::default(), 0, Some(0)),
            Verdict::Vacuous { needed: 1, .. }
        ));
    }

    #[test]
    fn a_failure_or_a_bad_exit_is_red_whatever_else_is_true() {
        let r = Results::new(vec![Case::pass("a"), Case::fail("b", "x")]);
        assert!(matches!(judge(&r, 1, Some(0)), Verdict::Red { .. }));
        let ok = Results::new(vec![Case::pass("a")]);
        assert!(
            matches!(judge(&ok, 1, Some(2)), Verdict::Red { why, .. } if why.contains("status 2"))
        );
        assert!(matches!(
            judge(&Results::default(), 1, Some(1)),
            Verdict::Red { why, .. } if why.contains("no test results")
        ));
    }

    fn pairs(n: &[String]) -> Vec<(String, String)> {
        n.iter().map(|t| (t.clone(), String::new())).collect()
    }

    fn with_errors<'a>(
        failing: &'a [String],
        errors: &'a [(String, String)],
        base: &'a [(String, String)],
    ) -> Inputs<'a> {
        Inputs {
            failing,
            output: "",
            signatures: &[],
            rerun_failing: None,
            baseline_failing: Some(base),
            failing_errors: errors,
            quarantined: &[],
            own_selected: &[],
            finished: true,
        }
    }

    fn e(t: &str, m: &str) -> (String, String) {
        (t.to_string(), m.to_string())
    }

    #[test]
    fn a_base_red_excuses_only_the_same_error() {
        let f = names(&["a"]);
        // Same name, same error up to digits and paths: baseline.
        let base = [e("a", "assertion failed at /x/y.rs:12: left == 3")];
        let here = [e("a", "assertion failed at /other/z.rs:99: left == 7")];
        assert_eq!(
            classify(&with_errors(&f, &here, &base)),
            RedClass::Baseline { tests: f.clone() }
        );
        // Same name, another message: the change's own, with both errors quoted.
        let here = [e("a", "index out of bounds")];
        assert_eq!(
            classify(&with_errors(&f, &here, &base)),
            RedClass::Product {
                tests: f.clone(),
                excused: vec![],
                flaky: vec![],
                changed: vec![(
                    "a".into(),
                    "assertion failed at /x/y.rs:12: left == 3".into(),
                    "index out of bounds".into()
                )],
            }
        );
        // No error read here, but one on record: not excused.
        assert!(matches!(
            classify(&with_errors(&f, &[], &base)),
            RedClass::Product { .. }
        ));
        // Nothing recorded at the base: by name.
        let base = [e("a", "")];
        assert_eq!(
            classify(&with_errors(&f, &here, &base)),
            RedClass::Baseline { tests: f.clone() }
        );
    }

    fn sig() -> Vec<Signature> {
        vec![Signature {
            name: "no-device".into(),
            pattern: "No (devices|simulators) found".into(),
            advice: "plug a device in".into(),
        }]
    }

    fn inputs<'a>(
        failing: &'a [String],
        output: &'a str,
        sigs: &'a [Signature],
        rerun: Option<&'a [String]>,
        base: Option<&'a [(String, String)]>,
        q: &'a [String],
    ) -> Inputs<'a> {
        Inputs {
            failing_errors: &[],
            failing,
            output,
            signatures: sigs,
            rerun_failing: rerun,
            baseline_failing: base,
            quarantined: q,
            own_selected: &[],
            finished: true,
        }
    }

    #[test]
    fn an_own_test_that_passed_one_rerun_is_not_flaky() {
        let f = names(&["mine", "theirs"]);
        let again = names(&[]);
        let own = names(&["mine"]);
        // Both passed the rerun: the unrelated one is flaky, the change's own one stays red.
        let mut i = inputs(&f, "", &[], Some(&again), None, &[]);
        i.own_selected = &own;
        match classify(&i) {
            RedClass::Product { tests, flaky, .. } => {
                assert_eq!(tests, names(&["mine"]));
                assert_eq!(flaky, names(&["theirs"]));
            }
            c => panic!("{c:?}"),
        }
        // Only the own test failed: not Flaky either.
        let only = names(&["mine"]);
        let mut i = inputs(&only, "", &[], Some(&again), None, &[]);
        i.own_selected = &own;
        assert!(matches!(classify(&i), RedClass::Product { .. }));
        // Without the own list it is flaky, as before.
        let i = inputs(&only, "", &[], Some(&again), None, &[]);
        assert!(matches!(classify(&i), RedClass::Flaky { .. }));
    }

    #[test]
    fn a_run_that_was_cut_off_is_never_baseline_quarantined_or_flaky() {
        let f = names(&["a"]);
        let base = pairs(&f);
        let rerun: Vec<String> = vec![];
        let cut = |q: &[String], rerun: Option<&[String]>, base: Option<&[(String, String)]>| {
            classify(&Inputs {
                finished: false,
                ..inputs(&f, "", &[], rerun, base, q)
            })
        };
        let only_set_aside =
            |c: RedClass| matches!(&c, RedClass::Product { tests, .. } if tests.is_empty());
        // Only base-red failures: set aside, but the run is still a red.
        let c = cut(&[], None, Some(&base));
        assert!(only_set_aside(c.clone()), "{c:?}");
        assert!(matches!(&c, RedClass::Product { excused, .. } if *excused == f));
        // Only quarantined failures.
        let c = cut(&f, None, None);
        assert!(only_set_aside(c.clone()), "{c:?}");
        // Only failures that passed on a rerun.
        let c = cut(&[], Some(&rerun), None);
        assert!(only_set_aside(c.clone()), "{c:?}");
        // The same inputs of a run that finished are excused as before.
        for done in [
            inputs(&f, "", &[], None, Some(&base), &[]),
            inputs(&f, "", &[], None, None, &f),
            inputs(&f, "", &[], Some(&rerun), None, &[]),
        ] {
            assert!(!matches!(classify(&done), RedClass::Product { .. }));
        }
        // A new failure in a cut-off run stays the product's.
        let two = names(&["a", "b"]);
        let c = classify(&Inputs {
            finished: false,
            ..inputs(&two, "", &[], None, Some(&base), &[])
        });
        assert!(matches!(&c, RedClass::Product { tests, .. } if *tests == names(&["b"])));
    }

    #[test]
    fn the_machines_fault_is_never_the_tasks() {
        let f = names(&["t1"]);
        let s = sig();
        let c = classify(&inputs(&f, "boom: No devices found\n", &s, None, None, &[]));
        assert!(matches!(c, RedClass::Environmental { signature, .. } if signature == "no-device"));
        // Even with no failing test named at all.
        let c = classify(&inputs(&[], "No simulators found", &s, None, None, &[]));
        assert!(matches!(c, RedClass::Environmental { .. }));
    }

    #[test]
    fn flaky_baseline_and_product_are_told_apart() {
        let f = names(&["a", "b"]);
        // Both pass on rerun: flaky.
        let none: Vec<String> = vec![];
        assert_eq!(
            classify(&inputs(&f, "", &[], Some(&none), None, &[])),
            RedClass::Flaky { tests: f.clone() }
        );
        // Both still fail, and both fail at the base: baseline.
        assert_eq!(
            classify(&inputs(&f, "", &[], Some(&f), Some(&pairs(&f)), &[])),
            RedClass::Baseline { tests: f.clone() }
        );
        // Both still fail and only one is old: the task owns the other.
        let base = names(&["a"]);
        assert_eq!(
            classify(&inputs(&f, "", &[], Some(&f), Some(&pairs(&base)), &[])),
            RedClass::Product {
                tests: names(&["b"]),
                excused: names(&["a"]),
                flaky: vec![],
                changed: vec![]
            }
        );
        // One flaked, one is real: product, naming only the real one.
        let again = names(&["b"]);
        assert_eq!(
            classify(&inputs(&f, "", &[], Some(&again), None, &[])),
            RedClass::Product {
                tests: names(&["b"]),
                excused: vec![],
                flaky: names(&["a"]),
                changed: vec![]
            }
        );
        // No rerun, no baseline: product.
        assert_eq!(
            classify(&inputs(&f, "", &[], None, None, &[])),
            RedClass::Product {
                tests: f.clone(),
                excused: vec![],
                flaky: vec![],
                changed: vec![]
            }
        );
    }

    #[test]
    fn quarantine_excuses_only_what_it_names() {
        let f = names(&["a", "b"]);
        let q = names(&["a", "b", "zzz"]);
        assert_eq!(
            classify(&inputs(&f, "", &[], None, None, &q)),
            RedClass::Quarantined { tests: f.clone() }
        );
        let q = names(&["a"]);
        assert_eq!(
            classify(&inputs(&f, "", &[], None, None, &q)),
            RedClass::Product {
                tests: names(&["b"]),
                excused: names(&["a"]),
                flaky: vec![],
                changed: vec![]
            }
        );
    }

    #[test]
    fn closing_verdicts_rank_worst_first() {
        assert!(Closing::Unproven < Closing::Unverified);
        assert!(Closing::Unverified < Closing::Untested);
        assert!(Closing::Untested < Closing::Verified);
        let o = |v: &[(&str, SuiteOutcome)]| {
            closing(
                &v.iter()
                    .map(|(n, o)| (n.to_string(), o.clone()))
                    .collect::<Vec<_>>(),
            )
            .0
        };
        use SuiteOutcome::*;
        assert_eq!(o(&[("unit", Proven), ("e2e", Reused)]), Closing::Verified);
        assert_eq!(
            o(&[("unit", Proven), ("e2e", Skipped)]),
            Closing::Unverified
        );
        assert_eq!(o(&[("unit", Flaky)]), Closing::Unverified);
        // Left to landing is no proof and no red.
        assert_eq!(
            o(&[("unit", Proven), ("win", LeftToLanding)]),
            Closing::Unverified
        );
        assert_eq!(o(&[("unit", Proven), ("e2e", Vacuous)]), Closing::Unproven);
        assert_eq!(
            o(&[("unit", Skipped), ("e2e", Environmental)]),
            Closing::Unproven
        );
        assert_eq!(o(&[("unit", NotSelected)]), Closing::Untested);
        assert_eq!(o(&[]), Closing::Untested);
        // A suite that was not selected does not dilute the others.
        assert_eq!(
            o(&[("unit", Proven), ("e2e", NotSelected)]),
            Closing::Verified
        );
        let (c, note) = closing(&[("unit".into(), Proven), ("e2e".into(), Skipped)]);
        assert_eq!(c, Closing::Unverified);
        assert_eq!(
            note,
            "unverified: unit: green, with proof; e2e: skipped by force, a debt was recorded"
        );
        for c in [
            Closing::Unproven,
            Closing::Unverified,
            Closing::Untested,
            Closing::Verified,
        ] {
            assert_eq!(Closing::from_name(c.name()), Some(c));
        }
    }
}
