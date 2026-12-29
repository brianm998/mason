// SPDX-License-Identifier: GPL-3.0-or-later

//! The base check before the cause hunt (#3568, decision 3593).
//!
//! A red that reproduced after triage and that the known-red ledger does not hold is run at the
//! batch's base first, those tests alone. One that is red there the same way goes into the shared
//! ledger with one fix task and is excused, so this batch and the next ones do not search for
//! it. Only what is left starts the cause hunt, with its base verdict recorded.
//!
//! The run itself is `Runner`'s (`landing.rs`); here is what its report says and what is done
//! with it.

use crate::basecheck::{self, Seen};
use crate::batch_red_tests::Report;
use crate::daemon::Daemon;
use crate::landing_triage::{Errors, Named};
use mason_core::ProjectId;
use std::collections::BTreeMap;
use std::sync::Arc;

/// What a test showed at the base.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    /// Red at the base: suite to `(test, first failure line there)`.
    pub red: Errors,
    /// The error the ledger records for each of `red`, in the verdict's own form.
    pub recorded: Errors,
    /// Green there, or no such test there.
    pub green: Named,
}

fn same_test(a: &str, b: &str) -> bool {
    a == b || (crate::suites::is_script_id(a) && crate::suites::exit_id(b) == a)
}

impl Reading {
    /// Take what a run at the base judged of `asked`. A test the run said nothing of (the
    /// runner was lost, the run was cut, the build failed) stays unread.
    pub fn take(&mut self, asked: &Named, report: &Report) {
        for (suite, tests) in asked {
            for test in tests {
                let red = report
                    .reds
                    .iter()
                    .find(|r| &r.suite == suite && same_test(test, &r.name));
                let has = |named: &Named| {
                    named
                        .get(suite)
                        .is_some_and(|n| n.iter().any(|n| same_test(test, n)))
                };
                if let Some(r) = red {
                    let error = report
                        .errors
                        .get(suite)
                        .and_then(|e| e.iter().find(|(n, _)| same_test(test, n)))
                        .map_or_else(String::new, |(_, e)| e.clone());
                    self.recorded
                        .entry(suite.clone())
                        .or_default()
                        .push((test.clone(), error));
                    self.red
                        .entry(suite.clone())
                        .or_default()
                        .push((test.clone(), r.first_failure_line.clone()));
                } else if has(&report.passes) || has(&report.absent) {
                    self.green
                        .entry(suite.clone())
                        .or_default()
                        .push(test.clone());
                }
            }
        }
    }

    /// The tests of `asked` that no run has judged yet.
    pub fn unread(&self, asked: &Named) -> Named {
        let mut out = Named::new();
        for (suite, tests) in asked {
            let left: Vec<String> = tests
                .iter()
                .filter(|t| {
                    !self
                        .red
                        .get(suite)
                        .is_some_and(|r| r.iter().any(|(n, _)| n == *t))
                        && !self.green.get(suite).is_some_and(|g| g.contains(t))
                })
                .cloned()
                .collect();
            if !left.is_empty() {
                out.insert(suite.clone(), left);
            }
        }
        out
    }
}

/// The reproduced reds the ledger does not hold: in `real` and still red when rerun alone. A
/// test that passed alone and was red only with its binary is not reproduced by running it alone.
pub(crate) fn unexplained(real: &Named, still_red: &Named) -> Named {
    real.iter()
        .filter_map(|(suite, tests)| {
            let again = still_red.get(suite)?;
            let both: Vec<String> = tests
                .iter()
                .filter(|t| again.contains(t))
                .cloned()
                .collect();
            (!both.is_empty()).then(|| (suite.clone(), both))
        })
        .collect()
}

/// Where the batch's red and the base's red are compared and what each came to.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outcome {
    /// Red at the base the same way, ledgered: `(test, fix)` by suite. Not the batch's.
    pub excused: BTreeMap<String, Vec<(String, Option<String>)>>,
    /// Red at the base another way: the batch's.
    pub different: Named,
    pub green: Named,
    pub unknown: Named,
}

impl Outcome {
    /// The line for the batch note.
    pub fn note(&self) -> String {
        let list = |n: &Named| n.values().flatten().cloned().collect::<Vec<_>>().join(", ");
        let mut parts = vec![];
        for (test, fix) in self.excused.values().flatten() {
            parts.push(match fix {
                Some(f) => format!("base: red for {test} (fix: {f})"),
                None => format!("base: red for {test} (no fix is tracked)"),
            });
        }
        if !self.different.is_empty() {
            parts.push(format!(
                "base: red with another error for {}",
                list(&self.different)
            ));
        }
        if !self.green.is_empty() {
            parts.push(format!("base: green for {}", list(&self.green)));
        }
        if !self.unknown.is_empty() {
            parts.push(format!("base: unknown for {}", list(&self.unknown)));
        }
        parts.join("; ")
    }
}

/// What a base check is about.
pub(crate) struct Checked<'a> {
    pub project: ProjectId,
    pub project_name: &'a str,
    pub base: &'a str,
    /// The batch's members: a test whose fix is one of them is not excused, or the fix would
    /// land without having fixed it.
    pub members: &'a [u64],
}

/// Judge `asked` by `reading`: what is red at the base with the batch's own first error (in
/// `batch`) goes into the ledger with one fix task per test and is excused.
pub(crate) fn settle(
    d: &Arc<Daemon>,
    c: &Checked,
    asked: &Named,
    reading: &Reading,
    batch: &Errors,
) -> Outcome {
    let mut out = Outcome {
        green: reading.green.clone(),
        unknown: reading.unread(asked),
        ..Default::default()
    };
    let normal = |e: &str| mason_testing::basered::normalise(e);
    for (suite, reds) in &reading.red {
        let was = batch.get(suite).map(Vec::as_slice).unwrap_or_default();
        let (same, other): (Vec<_>, Vec<_>) = reds.iter().partition(|(test, error)| {
            let mine = was
                .iter()
                .find(|(n, _)| same_test(test, n))
                .map_or("", |(_, e)| e.as_str());
            normal(mine) == normal(error)
        });
        if !other.is_empty() {
            out.different.insert(
                suite.clone(),
                other.iter().map(|(t, _)| t.clone()).collect(),
            );
        }
        if same.is_empty() {
            continue;
        }
        let tests: Vec<String> = same.iter().map(|(t, _)| t.clone()).collect();
        let errors: Vec<(String, String)> = reading
            .recorded
            .get(suite)
            .into_iter()
            .flatten()
            .filter(|(t, _)| tests.contains(t))
            .cloned()
            .collect();
        let tail = same
            .iter()
            .map(|(t, e)| format!("{t}: FAILED {e}"))
            .collect::<Vec<_>>()
            .join("\n");
        let alone = crate::suites::red_alone::sift(
            d,
            &crate::suites::red_alone::Red {
                project: c.project,
                commit: c.base,
                suite,
                tests: &tests,
                printed: &tail,
                held: true,
                command: None,
                build: None,
            },
        );
        // Flaky at the base: not the batch's, and nothing is filed for it (#4448).
        for test in &alone.passed {
            out.excused
                .entry(suite.clone())
                .or_default()
                .push((test.clone(), None));
        }
        let tests = alone.standing(&tests);
        if tests.is_empty() {
            continue;
        }
        let fixes = basecheck::record_red_with_errors(
            d,
            suite,
            &Seen {
                project: c.project,
                project_name: c.project_name,
                task: 0,
                step: suite,
                base: c.base,
                cmd: &format!(
                    "the suite `{suite}` on these tests alone: {}",
                    tests.join(" ")
                ),
                log_tail: &tail,
                run: None,
                follows: None,
            },
            &tests,
            &errors,
        );
        let ledger = d.store.ledger().unwrap_or_default();
        for test in tests {
            let held = ledger.iter().any(|r| &r.suite == suite && r.test == test);
            let fix = fixes
                .iter()
                .find(|(t, _)| *t == test)
                .and_then(|(_, f)| f.clone());
            let own = matches!(&fix, Some(basecheck::Fix::Task(n)) if c.members.contains(n));
            if held && !own {
                out.excused
                    .entry(suite.clone())
                    .or_default()
                    .push((test, fix.map(|f| f.text())));
            }
        }
    }
    out
}
