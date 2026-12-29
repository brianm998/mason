// SPDX-License-Identifier: GPL-3.0-or-later

//! The checks and test-step suites that are running now, which a takeover waits for (#1329).
//!
//! A takeover used to wait for landing batches only, so every `mason update` threw away the
//! checks in flight (on 2026-11-27 one cost #1291 an hour). A `run_check` call and a test
//! step's suite register here when they begin to run, wherever they run (here, GitHub or a
//! node). While a takeover drains, a check or suite that has not begun waits at its door
//! ([`Live::hold_new`]); one that has begun finishes and reports as usual.

use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An agent's `run_check` call.
    Check,
    /// A suite of a task's test step.
    Suite,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub task: u64,
    pub run: u64,
    /// A check's own number: two checks of one step share `kind`, `task` and `run`. 0 for a
    /// suite.
    pub number: u64,
    /// The check's scope or the suite's name.
    pub what: String,
    /// Where it runs: `here`, `GitHub`, or the node's resource.
    pub place: String,
    /// It has passed its door: it is running (or queued for its place after the door).
    pub begun: bool,
    pub since_ms: u64,
}

impl Item {
    /// `#1291 check (exit-scripts, marmot, 12 min)`.
    pub fn line(&self, now_ms: u64) -> String {
        let kind = match self.kind {
            Kind::Check => "check",
            Kind::Suite => "suite",
        };
        format!(
            "#{} {kind} ({}, {}, {})",
            self.task,
            self.what,
            self.place,
            mason_core::checks::dur(now_ms.saturating_sub(self.since_ms)),
        )
    }
}

#[derive(Default)]
pub struct Live {
    items: Mutex<Vec<Item>>,
    /// Running agent steps that may give their session back for a command of their own
    /// (decision 1485).
    pub(crate) own_waits: Mutex<
        std::collections::HashMap<mason_core::TaskId, std::sync::Arc<crate::ownwait::OwnWait>>,
    >,
}

impl Live {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Item>> {
        self.items.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A `run_check` call of `task`'s run is made, known by `number`. It counts only once it
    /// has begun.
    pub fn enter_check(&self, number: u64, task: u64, run: u64, what: &str, now_ms: u64) {
        self.lock().push(Item {
            kind: Kind::Check,
            task,
            run,
            number,
            what: what.into(),
            place: "here".into(),
            begun: false,
            since_ms: now_ms,
        });
    }

    /// The call ended (a result, or the run is gone).
    pub fn leave_check(&self, number: u64) {
        self.lock()
            .retain(|i| !(i.kind == Kind::Check && i.number == number));
    }

    /// A step's suites are over or between suites: none of `task`'s counts.
    pub fn leave_suites(&self, task: u64) {
        self.lock()
            .retain(|i| !(i.kind == Kind::Suite && i.task == task));
    }

    /// Has this check passed its door already (a later phase of it goes on)?
    pub fn check_has_begun(&self, number: u64) -> bool {
        self.lock()
            .iter()
            .any(|i| i.kind == Kind::Check && i.number == number && i.begun)
    }

    /// Has any check or suite of the run passed its door?
    pub fn has_begun(&self, kind: Kind, task: u64, run: u64) -> bool {
        self.lock()
            .iter()
            .any(|i| i.kind == kind && i.task == task && i.run == run && i.begun)
    }

    /// The check passes its door: it counts as running from here, at `place`.
    pub fn begin_check(&self, number: u64, place: &str, now_ms: u64) {
        if let Some(i) = self
            .lock()
            .iter_mut()
            .find(|i| i.kind == Kind::Check && i.number == number)
        {
            if !i.begun {
                i.begun = true;
                i.since_ms = now_ms;
            }
            i.place = place.into();
        }
    }

    /// A suite of `task`'s test step starts to run.
    pub fn begin_suite(&self, task: u64, run: u64, what: &str, place: &str, now_ms: u64) {
        let mut g = self.lock();
        g.retain(|i| !(i.kind == Kind::Suite && i.task == task));
        g.push(Item {
            kind: Kind::Suite,
            task,
            run,
            number: 0,
            what: what.into(),
            place: place.into(),
            begun: true,
            since_ms: now_ms,
        });
    }

    /// What is running now: the checks and suites that have begun.
    pub fn running(&self) -> Vec<Item> {
        self.lock().iter().filter(|i| i.begun).cloned().collect()
    }

    /// The door of a check or suite that has not begun: wait while `draining`, keeping the
    /// place in line (nothing is queued yet). `false` if `wanted` turned false meanwhile.
    pub fn hold_new(draining: &dyn Fn() -> bool, wanted: &dyn Fn() -> bool) -> bool {
        Self::hold_new_timed(draining, wanted, &crate::daemon::now_ms, &|| {
            std::thread::sleep(Duration::from_millis(200))
        })
        .0
    }

    /// [`Live::hold_new`] on a clock given, with the pause between looks given too: the same
    /// answer, and how long it waited (`None` if the door was open at once). A takeover's
    /// cost record keeps that (#2088).
    pub fn hold_new_timed(
        draining: &dyn Fn() -> bool,
        wanted: &dyn Fn() -> bool,
        now_ms: &dyn Fn() -> u64,
        pause: &dyn Fn(),
    ) -> (bool, Option<u64>) {
        let from = now_ms();
        let mut waited = false;
        while draining() {
            if !wanted() {
                return (false, Some(now_ms().saturating_sub(from)));
            }
            waited = true;
            pause();
        }
        let ok = wanted();
        (ok, waited.then(|| now_ms().saturating_sub(from)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_counts_once_it_has_begun_and_not_after_it_leaves() {
        let l = Live::default();
        l.enter_check(1, 1291, 5, "exit-scripts", 0);
        assert!(l.running().is_empty());
        l.begin_check(1, "marmot", 1_000);
        let r = l.running();
        assert_eq!(r.len(), 1);
        assert_eq!(
            r[0].line(721_000),
            "#1291 check (exit-scripts, marmot, 12 min)"
        );
        l.leave_check(1);
        assert!(l.running().is_empty());
    }

    #[test]
    fn a_check_that_leaves_takes_only_its_own_entry() {
        let l = Live::default();
        l.enter_check(1, 1291, 5, "old", 0);
        l.begin_check(1, "GitHub", 0);
        l.enter_check(2, 1291, 5, "new", 0);
        assert!(
            !l.check_has_begun(2),
            "the older check's door is not its own"
        );
        l.begin_check(2, "marmot", 0);
        assert_eq!(l.running()[0].place, "GitHub");
        l.leave_check(1);
        let r = l.running();
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].what.as_str(), r[0].place.as_str()), ("new", "marmot"));
    }

    #[test]
    fn a_suite_replaces_the_one_before_it_and_leaves_with_its_step() {
        let l = Live::default();
        l.begin_suite(7, 2, "unit", "here", 0);
        l.begin_suite(7, 2, "integration", "GitHub", 0);
        assert_eq!(l.running().len(), 1);
        assert_eq!(l.running()[0].what, "integration");
        l.leave_suites(7);
        assert!(l.running().is_empty());
    }

    #[test]
    fn the_door_opens_when_the_drain_ends_and_closes_on_a_gone_run() {
        assert!(Live::hold_new(&|| false, &|| true));
        assert!(!Live::hold_new(&|| true, &|| false));
    }

    #[test]
    fn the_door_says_how_long_it_held_on_the_clock_it_was_given() {
        let t = std::cell::Cell::new(100u64);
        let looks = std::cell::Cell::new(0);
        let (ok, held) = Live::hold_new_timed(
            &|| {
                looks.set(looks.get() + 1);
                looks.get() <= 3
            },
            &|| true,
            &|| t.get(),
            &|| t.set(t.get() + 250),
        );
        assert!(ok);
        assert_eq!(held, Some(750));
        let (_, none) = Live::hold_new_timed(&|| false, &|| true, &|| t.get(), &|| {});
        assert_eq!(none, None);
    }
}
