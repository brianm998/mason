// SPDX-License-Identifier: GPL-3.0-or-later

//! Triage of a red verify run before the batch is called red (#3554, decision 3340).
//!
//! Most landing reds are not the batch's: a test that fails once and passes alone was flaky, and
//! one that is in the known-red ledger is red at the base too. Neither is a reason to hold the
//! queue in "finding the cause". [`classify`] sorts the failing tests of a run, given the tests
//! that still failed when rerun alone, into flaky, red at the base and real; only a real one
//! sends the batch to the cause hunt.
//!
//! The base verdict here is the known-red ledger ([`knownred::known_at`]): a quarantine excuses by
//! name, a base-red entry only a failure that reads as the one it records (#2387). What is left
//! is then run at the base before the cause hunt ([`crate::landing_base_first`], #3568).
//! A pass alone clears nothing by itself: landing confirms it with a rerun of the test's binary
//! (decision 2625), and [`Triage::unconfirmed`] makes it real when that is red.

use crate::daemon::{now_ms, Daemon};
use crate::knownred::{self, Known};
use mason_core::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// Tests by suite (or test step) name.
pub type Named = BTreeMap<String, Vec<String>>;

/// What failed, by suite: `(test, first failure line)`.
pub type Errors = BTreeMap<String, Vec<(String, String)>>;

/// One filing at a time: two batches that see the same flake file one task.
static GATE: Mutex<()> = Mutex::new(());

/// What the triage made of the failing tests of a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Triage {
    /// Red once, green when rerun alone.
    pub flaky: Named,
    /// Still red when rerun, and known red at the base: `(test, fix)`.
    pub at_base: BTreeMap<String, Vec<(String, Option<String>)>>,
    /// Still red when rerun and not known red at the base: the batch's red.
    pub real: Named,
}

impl Triage {
    /// A red remains that the batch has to find the cause of.
    pub fn batch_red(&self) -> bool {
        !self.real.is_empty()
    }

    /// The batch is green after the triage. Flaky tests need their confirming run green
    /// (`confirmed`, decision 2625). Tests red at the base need none, unless the suite stopped at
    /// its first failing binary (`stopped_early`): then the tests after it never ran.
    pub fn clears(&self, confirmed: bool, stopped_early: bool) -> bool {
        !self.batch_red() && (confirmed || (self.flaky_count() == 0 && !stopped_early))
    }

    pub fn flaky_count(&self) -> usize {
        self.flaky.values().map(Vec::len).sum()
    }

    pub fn base_count(&self) -> usize {
        self.at_base.values().map(Vec::len).sum()
    }

    /// The base check found these red at the base too (#3568): they are not the batch's.
    pub fn excuse(&mut self, at_base: &BTreeMap<String, Vec<(String, Option<String>)>>) {
        for (suite, found) in at_base {
            if let Some(real) = self.real.get_mut(suite) {
                real.retain(|t| !found.iter().any(|(f, _)| f == t));
                if real.is_empty() {
                    self.real.remove(suite);
                }
            }
            self.at_base
                .entry(suite.clone())
                .or_default()
                .extend(found.iter().cloned());
        }
    }

    /// The tests that passed alone were red again with their binary: they are real.
    pub fn unconfirmed(&mut self) {
        for (suite, tests) in std::mem::take(&mut self.flaky) {
            self.real.entry(suite).or_default().extend(tests);
        }
    }

    /// The flaky tests the rerun saw pass (`passes`, by suite).
    pub fn flaky_seen(&self, passes: &Named) -> Named {
        self.flaky
            .iter()
            .filter_map(|(suite, tests)| {
                let passed = passes.get(suite)?;
                let seen: Vec<String> = tests
                    .iter()
                    .filter(|t| passed.contains(t))
                    .cloned()
                    .collect();
                (!seen.is_empty()).then(|| (suite.clone(), seen))
            })
            .collect()
    }

    /// The line for the batch note: "2 flaky, 1 red at base: not this batch's".
    pub fn note(&self) -> String {
        let mut parts = vec![];
        if self.flaky_count() > 0 {
            parts.push(format!("{} flaky", self.flaky_count()));
        }
        if self.base_count() > 0 {
            parts.push(format!("{} red at base", self.base_count()));
        }
        let real: usize = self.real.values().map(Vec::len).sum();
        if real > 0 {
            parts.push(format!("{real} reproduced"));
        }
        let tail = if self.batch_red() {
            "the rest is searched for"
        } else {
            "not this batch's"
        };
        format!("triage: {}: {tail}", parts.join(", "))
    }
}

/// What the rerun left red: the tests it names, and every test of a suite it is red for without
/// naming any (its build failed, or it could not tell).
pub fn still_red(failing: &Named, failed: &BTreeSet<String>, named: &Named) -> Named {
    let mut out = named.clone();
    for suite in failed {
        if named.get(suite).is_none_or(Vec::is_empty) {
            if let Some(tests) = failing.get(suite) {
                out.insert(suite.clone(), tests.clone());
            }
        }
    }
    out
}

/// Sort `failing` (the failing tests of the verify run) given `still_red` (those that failed
/// again when rerun alone) and the ledger `known` for each suite.
pub fn classify(failing: &Named, still_red: &Named, known: &dyn Fn(&str) -> Vec<Known>) -> Triage {
    let mut t = Triage::default();
    for (suite, tests) in failing {
        let again = still_red.get(suite).map(Vec::as_slice).unwrap_or(&[]);
        let ledger = known(suite);
        for test in tests {
            if !again.contains(test) {
                t.flaky.entry(suite.clone()).or_default().push(test.clone());
            } else if let Some(k) = ledger.iter().find(|k| &k.test == test) {
                t.at_base
                    .entry(suite.clone())
                    .or_default()
                    .push((test.clone(), k.fix.clone()));
            } else {
                t.real.entry(suite.clone()).or_default().push(test.clone());
            }
        }
    }
    t
}

/// [`classify`] over the daemon's known-red ledger, for the failures that read as `errors` says.
/// Nothing excuses a test one of the batch's `members` was filed to fix (s3748).
pub fn triage(
    d: &Daemon,
    members: &[u64],
    failing: &Named,
    still_red: &Named,
    errors: &Errors,
) -> Triage {
    classify(failing, still_red, &|suite| {
        let seen = errors.get(suite).map(Vec::as_slice).unwrap_or(&[]);
        let own = crate::autoquarantine::fixed_by(&d.store, suite, members, now_ms());
        let mut known = knownred::excusing(knownred::known_at(&d.store, suite, ""), seen);
        known.retain(|k| !own.contains(&k.test));
        known
    })
}

/// Record each flaky test (for `task`, a member of the batch), let the quarantine rules look at
/// it, and file one fix task per test that also failed when run alone (decision 4786): a test
/// that only passes alone is recorded and nothing is filed. A test whose task is open is not
/// filed again, however many batches saw it flake. Returns the task each test went to.
pub fn file_flaky(
    d: &Arc<Daemon>,
    project: ProjectId,
    task: u64,
    flaky: &Named,
) -> Vec<(String, String, Option<TaskId>)> {
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = vec![];
    for (suite, tests) in flaky {
        for test in tests {
            let _ = d.store.record_flaky_in(
                suite,
                test,
                task,
                d.task_project_name(TaskId(task)).as_deref(),
                now_ms(),
                false,
            );
        }
        crate::autoquarantine::consider(d, project, suite, tests);
        for test in tests {
            let name = d.project(project).map(|p| p.id.clone()).unwrap_or_default();
            let fails_alone =
                crate::runs_alone::failed_alone(&d.store, &name, suite, test, now_ms());
            let filed = file_once(d, project, suite, test, fails_alone);
            out.push((suite.clone(), test.clone(), filed));
        }
    }
    out
}

/// The open task for this test, or a new one when it `fails_alone`.
fn file_once(
    d: &Arc<Daemon>,
    project: ProjectId,
    suite: &str,
    test: &str,
    fails_alone: bool,
) -> Option<TaskId> {
    let title = crate::autoquarantine::title(suite, test);
    if let Ok(w) = d.world() {
        let mut open: Vec<TaskId> = w
            .tasks
            .values()
            .filter(|t| t.project == project && !t.state.is_terminal() && t.title == title)
            .map(|t| t.id)
            .collect();
        open.sort_by_key(|t| t.0);
        if let Some(t) = open.first() {
            return Some(*t);
        }
    }
    if !fails_alone {
        return None;
    }
    let body = format!(
        "`{test}` of suite `{suite}` failed in a landing batch's verify run and passed when rerun \
         alone, so the batch was not held for it; it has also failed when run alone. Find why it flakes (a race, a fixed sleep, a \
         timeout too tight for a busy machine, state shared between tests) and fix it; a retry \
         or a longer timeout alone is not a fix.\n\nFiled by landing's red triage."
    );
    let a = d
        .emit(EventKind::TaskFiled {
            project,
            title,
            body,
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .ok()?;
    a.effects.iter().find_map(|e| match e {
        Effect::TaskCreated { task } => Some(*task),
        _ => None,
    })
}
