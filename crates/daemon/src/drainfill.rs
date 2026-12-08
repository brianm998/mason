// SPDX-License-Identifier: GPL-3.0-or-later

//! Backfill of landing batches while a takeover drains (#1601).
//!
//! A drain that waits only for checks and test-step suites used to stop all landing for as
//! long as the longest check ran, up to `takeover_wait_s`. The takeover still waits for
//! everything; the only question here is whether a batch may start meanwhile: when it is
//! expected to end before the drain would end anyway, the takeover is no later for it.
//!
//! New checks and test-step suites follow the same idea: one expected to end inside the time
//! the drain was going to wait anyway starts; the rest wait at the door. Batches use the very
//! same window ([`work_window`]): a waited-for check that is overdue or has no history counts
//! as the time left to the deadline, not as "unknown, so nothing starts" (which let a single
//! overdue check hold every batch for an hour).
//!
//! The rule is pure: a window and the expected length decide. A batch of unknown typical length
//! is held, so a batch never starts on a guess, and none starts that would outlast the deadline.

use crate::Daemon;
use mason_core::TaskId;
use std::time::Duration;

/// How much longer a check or suite is expected to run: the typical length of its step less
/// the time it has run. `None` when no typical length is known or it is already overdue (then
/// nobody can say when it ends).
pub fn remaining(typical_hi: Option<u64>, elapsed_ms: u64) -> Option<Duration> {
    let hi = typical_hi?;
    (hi > elapsed_ms).then(|| Duration::from_millis(hi - elapsed_ms))
}

/// May a batch (or check) expected to run `typical` start inside the window?
pub fn admits(window: Option<Duration>, typical: Option<Duration>) -> bool {
    match (window, typical) {
        (Some(w), Some(t)) => t <= w,
        _ => false,
    }
}

/// The typical length of a project's batches: the high end of the middle half of the spans
/// `(started, finished)` (ms) of its landed batches; none under five of them.
pub fn typical_span(spans: &[(u64, u64)]) -> Option<Duration> {
    let v: Vec<u64> = spans.iter().map(|(a, b)| b.saturating_sub(*a)).collect();
    mason_core::progress::middle_half(&v).map(|(_, hi)| Duration::from_millis(hi))
}

/// The typical landing time of `project`, from its landed batches.
pub fn typical_batch(d: &Daemon, project: &str) -> Option<Duration> {
    let spans: Vec<(u64, u64)> = d
        .store
        .batches(Some(project), 200)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.phase == "landed")
        .filter_map(|b| b.finished_at.map(|f| (b.at, f)))
        .collect();
    typical_span(&spans)
}

/// The window for new checks, suites and landing batches while a takeover drains: the longest expected remaining
/// time of the checks and suites the drain was already waiting for, never past `left` (the time
/// to the drain's deadline). One with no expected end (no history, or overdue) counts as `left`:
/// the takeover comes then at the latest whatever it does. `None` with nothing waited for.
pub fn work_window(remaining: &[Option<Duration>], left: Duration) -> Option<Duration> {
    remaining
        .iter()
        .map(|r| r.map_or(left, |r| r.min(left)))
        .max()
        .filter(|w| !w.is_zero())
}

/// [`work_window`] of the checks and suites that had begun by `drain_since_ms`. Work admitted
/// during the drain is left out, so it never widens the window it was admitted into.
pub fn work_window_now(d: &Daemon, drain_since_ms: u64, left: Duration) -> Option<Duration> {
    let items: Vec<_> = d
        .live
        .running()
        .into_iter()
        .filter(|i| i.since_ms <= drain_since_ms)
        .collect();
    if items.is_empty() {
        return None;
    }
    let now = crate::daemon::now_ms();
    let w = d.world().ok();
    let ix = w.as_deref().map(crate::views::RunIndex::of_world);
    let rem: Vec<Option<Duration>> = items
        .iter()
        .map(|i| {
            let (w, ix) = (w.as_deref()?, ix.as_ref()?);
            let t = w.tasks.get(&TaskId(i.task))?;
            let step = match i.kind {
                crate::livework::Kind::Suite => t.step.as_str(),
                crate::livework::Kind::Check => "test",
            };
            remaining(
                ix.typical_hi(t.project, step),
                now.saturating_sub(i.since_ms),
            )
        })
        .collect();
    work_window(&rem, left)
}

/// Why the drain holds a batch of `typical` length, for the Landing page: what the batch takes
/// and what the wait has left. `window` is the work window ([`work_window`]).
pub fn hold_reason(window: Option<Duration>, typical: Option<Duration>) -> String {
    let min = |d: Duration| d.as_secs().div_ceil(60);
    match (window, typical) {
        (_, None) => "its typical length is unknown, so it cannot be shown to fit the wait".into(),
        (None, Some(t)) => format!(
            "a batch here takes about {} min and no running check gives the wait time to fit it",
            min(t)
        ),
        (Some(w), Some(t)) if t > w => format!(
            "a batch here takes about {} min, the wait has {} min left",
            min(t),
            min(w)
        ),
        (Some(w), Some(t)) => format!(
            "a batch here takes about {} min, which fits the {} min the wait has left",
            min(t),
            min(w)
        ),
    }
}

/// How long a check of `task` is expected to run: the typical length of its project's `test`
/// step, as a running one is counted in [`work_window_now`]. `None` when there is no history to say.
pub fn typical_check(d: &Daemon, task: TaskId) -> Option<Duration> {
    let w = d.world().ok()?;
    let t = w.tasks.get(&task)?;
    crate::views::RunIndex::of_world(&w)
        .typical_hi(t.project, "test")
        .map(Duration::from_millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landing::Landing;
    use mason_core::ProjectId;

    const MIN: u64 = 60_000;
    fn m(n: u64) -> Option<Duration> {
        Some(Duration::from_millis(n * MIN))
    }

    #[test]
    fn a_check_with_no_known_end_has_no_remaining_time() {
        assert_eq!(remaining(Some(45 * MIN), 5 * MIN), m(40));
        assert_eq!(remaining(Some(45 * MIN), 50 * MIN), None);
        assert_eq!(remaining(None, 0), None);
    }

    #[test]
    fn a_short_batch_fits_a_long_check_and_a_long_one_does_not() {
        assert!(admits(m(40), m(20)));
        assert!(admits(m(40), m(40)));
        assert!(!admits(m(40), m(90)));
        assert!(!admits(None, m(1)));
        assert!(!admits(m(40), None));
    }

    #[test]
    fn a_batch_fits_the_work_window_even_when_a_check_is_overdue() {
        let left = Duration::from_millis(40 * MIN);
        // One check ends in 5 min, another is overdue (no expected end): the window is the
        // time left, so a 25 min batch starts; before, the overdue check shut it out.
        let w = work_window(&[m(5), None], left);
        assert_eq!(w, m(40));
        assert!(admits(w, m(25)));
        // A batch that would outlast the time left stays held, and so does an unknown one.
        assert!(!admits(w, m(41)));
        assert!(!admits(w, None));
        // An urgent takeover has a short wait: the same batch no longer fits.
        let urgent = work_window(&[m(5), None], Duration::from_millis(10 * MIN));
        assert_eq!(urgent, m(10));
        assert!(!admits(urgent, m(25)));
        assert!(admits(urgent, m(10)));
        // Nothing waited for: no window, nothing starts.
        assert!(!admits(work_window(&[], left), m(1)));
    }

    #[test]
    fn the_hold_reason_names_the_batch_and_the_wait() {
        assert!(hold_reason(m(12), m(25)).contains("takes about 25 min, the wait has 12 min left"));
        assert!(hold_reason(m(40), m(25)).contains("fits"));
        assert!(hold_reason(m(12), None).contains("unknown"));
        assert!(hold_reason(None, m(25)).contains("25 min"));
    }

    #[test]
    fn typical_span_needs_five_batches() {
        let spans: Vec<(u64, u64)> = (0..5).map(|i| (0, (10 + i) * MIN)).collect();
        assert!(typical_span(&spans[..4]).is_none());
        assert_eq!(typical_span(&spans), m(13));
    }

    #[test]
    fn a_drain_whose_batches_survive_holds_no_batch_and_ends_with_the_drain() {
        let l = Landing::default();
        let (a, busy) = (ProjectId(1), ProjectId(2));
        l.set_draining(true);
        l.set_batches_survive(true);
        // No window at all, a batch already running, a batch of unknown length: all go on.
        l.test_set_running(busy, true);
        assert!(l.drain_admits(a, None));
        assert!(l.drain_admits(busy, None));
        assert!(!l.holds_batch_work(a));
        assert!(!l.holds_batch_work(busy));
        // New checks and suites still need to fit the window.
        assert!(l.holds_work(m(1)));
        // The drain ends (or is begun again): the setting is not left behind.
        l.set_draining(false);
        l.set_draining(true);
        assert!(l.holds_batch_work(ProjectId(9)));
    }

    #[test]
    fn landing_starts_a_fitting_batch_during_the_drain_and_holds_the_rest() {
        let l = Landing::default();
        let (short, long, busy) = (ProjectId(1), ProjectId(2), ProjectId(3));
        // Not draining: nothing is held.
        assert!(!l.holds_batch_work(short));
        l.set_draining(true);
        assert!(l.holds_batch_work(short));
        // The drain waits for a check expected to run 40 more minutes.
        l.set_drain_work_window(m(40));
        assert!(l.drain_admits(short, m(20)));
        assert!(!l.holds_batch_work(short), "the admitted batch may run");
        assert!(!l.drain_admits(long, m(90)));
        assert!(l.holds_batch_work(long));
        // A batch already running in the project: nothing new starts there.
        l.test_set_running(busy, true);
        assert!(!l.drain_admits(busy, m(1)));
        // The window closes (the check is nearly done): a project with no batch is held again.
        l.set_drain_work_window(m(5));
        assert!(!l.drain_admits(short, m(20)));
        assert!(l.holds_batch_work(short));
        // The drain ends: everything is let go again.
        l.set_draining(false);
        assert!(!l.holds_batch_work(long));
    }

    #[test]
    fn the_work_window_is_the_longest_wait_and_never_past_the_deadline() {
        let left = Duration::from_millis(30 * MIN);
        assert_eq!(work_window(&[], left), None);
        assert_eq!(work_window(&[m(10), m(20)], left), m(20));
        // A check with no expected end (overdue, or no history) is bounded by the deadline.
        assert_eq!(work_window(&[m(10), None], left), m(30));
        assert_eq!(work_window(&[m(50)], left), m(30));
        // At the deadline nothing fits any more.
        assert_eq!(work_window(&[None], Duration::ZERO), None);
    }

    #[test]
    fn a_drain_lets_in_a_check_or_suite_that_fits_and_holds_the_rest() {
        let l = Landing::default();
        // Not draining: nothing is held, whatever is known about it.
        assert!(!l.holds_work(None));
        l.set_draining(true);
        // No window yet: everything waits, as before.
        assert!(l.holds_work(m(1)));
        l.set_drain_work_window(m(40));
        assert!(!l.holds_work(m(20)));
        assert!(!l.holds_work(m(40)));
        assert!(l.holds_work(m(41)));
        // Work of unknown length never starts on a guess.
        assert!(l.holds_work(None));
        // The window shrinks as the waited-for checks end.
        l.set_drain_work_window(m(5));
        assert!(l.holds_work(m(20)));
        l.set_drain_work_window(None);
        assert!(l.holds_work(m(1)));
        // The work window leaves landing's own rule alone.
        assert!(l.holds_batch_work(ProjectId(1)));
        l.set_draining(false);
        assert!(!l.holds_work(m(90)));
        // A new drain starts with no window.
        l.set_draining(true);
        assert!(l.holds_work(m(1)));
    }
}
