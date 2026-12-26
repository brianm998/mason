// SPDX-License-Identifier: GPL-3.0-or-later

//! A red batch is judged again when the known-red ledger is written (s3879).
//!
//! A batch's red is judged once, by the triage, when the run ends. The hunt for its cause can
//! take hours, and a test may be recorded as red at the base while it goes on. [`Rejudge`] holds
//! what the red round still has to explain and drops what the ledger has come to hold, by the
//! same rule as the triage: a quarantine excuses by name, a base-red entry only a failure that
//! reads as the one it records (#2387), and nothing excuses a test a member of the batch was
//! filed to fix (s3748). A red suite that names no test is never excused.
//!
//! It reads the ledger only when [`Store::ledger_epoch`] has moved, so it is cheap enough for the
//! stop checks of a repair session and of a split search.

use crate::knownred::{self, Known};
use crate::landing_triage::{Errors, Named};
use crate::suites::OverRun;
use mason_store::Store;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Rejudge {
    epoch: u64,
    members: Vec<u64>,
    errors: Errors,
    /// The failing tests that are still the batch's.
    left: Named,
    /// Red suites that name no test.
    unnamed: BTreeSet<String>,
    /// `(suite, test)` the ledger came to hold, with its fix.
    excused: BTreeMap<(String, String), Option<String>>,
    /// A red suite stopped at its first failing binary, so the rest of it is unproven.
    pub(crate) stopped_early: bool,
}

/// The known reds of `suite` that nothing a member was filed to fix takes back.
fn held(store: &Store, suite: &str, members: &[u64]) -> Vec<Known> {
    let now = crate::daemon::now_ms();
    let own = crate::autoquarantine::fixed_by(store, suite, members, now);
    let mut known = knownred::known_at_time(store, suite, now);
    known.retain(|k| !own.contains(&k.test));
    known
}

/// Whether the ledger holds every failing test of `red`, however each failed: no repair is
/// started for such a red.
pub(crate) fn all_held(store: &Store, red: &OverRun, members: &[u64]) -> bool {
    !red.failed.is_empty()
        && red.failed.iter().all(|suite| {
            red.failing
                .get(suite)
                .is_some_and(|t| knownred::all_known(t, &held(store, suite, members)))
        })
}

/// `red` without the failing tests the ledger holds: what a repair may be asked to work on.
pub(crate) fn drop_held(store: &Store, red: &mut OverRun, members: &[u64]) {
    for (suite, tests) in &mut red.failing {
        let known = held(store, suite, members);
        tests.retain(|t| !known.iter().any(|k| &k.test == t));
    }
}

impl Rejudge {
    /// `epoch` is the ledger's as of the judgement `red` comes from.
    pub(crate) fn new(red: &OverRun, members: Vec<u64>, epoch: u64, stopped_early: bool) -> Self {
        let mut errors = Errors::new();
        for r in &red.test_report.reds {
            errors
                .entry(r.suite.clone())
                .or_default()
                .push((r.name.clone(), r.first_failure_line.clone()));
        }
        let mut left = Named::new();
        let mut unnamed = BTreeSet::new();
        for suite in &red.failed {
            match red.failing.get(suite) {
                Some(t) if !t.is_empty() => {
                    left.insert(suite.clone(), t.clone());
                }
                _ => {
                    unnamed.insert(suite.clone());
                }
            }
        }
        Rejudge {
            epoch,
            members,
            errors,
            left,
            unnamed,
            excused: Default::default(),
            stopped_early,
        }
    }

    /// Read the ledger again if it was written since the last time. Returns how many tests it has
    /// excused so far: a search that started at another number is judging the wrong red.
    pub(crate) fn refresh(&mut self, store: &Store) -> usize {
        let epoch = store.ledger_epoch();
        if epoch != self.epoch {
            // Kept from before the read: a write during it is read again the next time.
            self.epoch = epoch;
            for (suite, tests) in &mut self.left {
                let seen = self.errors.get(suite).map_or(&[][..], Vec::as_slice);
                let known = knownred::excusing(held(store, suite, &self.members), seen);
                tests.retain(|t| match known.iter().find(|k| &k.test == t) {
                    Some(k) => {
                        self.excused
                            .insert((suite.clone(), t.clone()), k.fix.clone());
                        false
                    }
                    None => true,
                });
            }
            self.left.retain(|_, t| !t.is_empty());
        }
        self.excused.len()
    }

    /// Nothing of the red is the batch's any more.
    pub(crate) fn cleared(&self) -> bool {
        !self.excused.is_empty() && self.left.is_empty() && self.unnamed.is_empty()
    }

    /// Take the excused tests out of `red`; true when it still named one of them.
    pub(crate) fn apply(&self, red: &mut OverRun) -> bool {
        let mut changed = false;
        for (suite, test) in self.excused.keys() {
            if let Some(tests) = red.failing.get_mut(suite) {
                let before = tests.len();
                tests.retain(|t| t != test);
                changed |= tests.len() != before;
                if tests.is_empty() {
                    red.failing.remove(suite);
                    red.failed.remove(suite);
                }
            }
        }
        changed
    }

    /// The batch note's line: what was excused, with the fix task of each.
    pub(crate) fn line(&self) -> String {
        let excused: Vec<Known> = self
            .excused
            .iter()
            .map(|((_, test), fix)| Known {
                test: test.clone(),
                fix: fix.clone(),
                base_error: None,
            })
            .collect();
        let refs: Vec<&Known> = excused.iter().collect();
        format!(
            "judged again as the known-red ledger changed: {}",
            knownred::lines(&refs).join("; ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red(failing: &[(&str, &[&str])], unnamed: &[&str]) -> OverRun {
        let failing: Named = failing
            .iter()
            .map(|(s, t)| (s.to_string(), t.iter().map(|t| t.to_string()).collect()))
            .collect();
        let mut failed: BTreeSet<String> = failing.keys().cloned().collect();
        failed.extend(unnamed.iter().map(|s| s.to_string()));
        OverRun {
            green: false,
            failed,
            failing,
            ..Default::default()
        }
    }

    #[test]
    fn a_suite_that_names_no_test_and_a_members_own_fix_are_never_excused() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("s.db")).unwrap();
        let vr = red(&[("u", &["a"])], &["build"]);
        let mut j = Rejudge::new(&vr, vec![1], store.ledger_epoch(), false);
        store
            .put_quarantine("u", "a", "owner", u64::MAX / 4, "task #7", 1)
            .unwrap();
        assert_eq!(j.refresh(&store), 1);
        assert!(!j.cleared(), "`build` names no test");
        let mut left = red(&[("u", &["a"])], &["build"]);
        assert!(j.apply(&mut left));
        assert_eq!(left.failed, ["build".to_string()].into());
        assert!(j.line().contains("a: known red, not yours (fix: task #7)"));
    }
}
