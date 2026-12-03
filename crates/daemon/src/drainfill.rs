// SPDX-License-Identifier: GPL-3.0-or-later

//! Backfill of landing batches while a takeover drains (#1601).
//!
//! A drain that waits only for checks and test-step suites used to stop all landing for as
//! long as the longest check ran, up to `takeover_wait_s`. The takeover still waits for
//! everything; the only question here is whether a batch may start meanwhile: when it is
//! expected to end before the drain would end anyway, the takeover is no later for it.
//!
//! The rule is pure: a window (how long the checks being waited for are expected to run) and
//! a typical batch length decide. Anything unknown says no, so a batch never starts on a guess.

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

/// The window: the longest expected remaining time of the checks waited for. `None` with no
/// check, or when any one of them has no expected end.
pub fn window(remaining: &[Option<Duration>]) -> Option<Duration> {
    let mut longest = None;
    for r in remaining {
        let r = (*r)?;
        longest = Some(longest.map_or(r, |l: Duration| l.max(r)));
    }
    longest
}

/// May a batch of the typical length start inside the window?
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

/// The window of the checks and suites running now, from the typical length of the step each
/// belongs to (a `run_check` counts as the project's `test` step).
pub fn window_now(d: &Daemon) -> Option<Duration> {
    let items = d.live.running();
    if items.is_empty() {
        return None;
    }
    let w = d.world().ok()?;
    let ix = crate::views::RunIndex::of_world(&w);
    let now = crate::daemon::now_ms();
    let rem: Vec<Option<Duration>> = items
        .iter()
        .map(|i| {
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
    window(&rem)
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
    fn a_check_with_no_known_end_gives_no_window() {
        assert_eq!(remaining(Some(45 * MIN), 5 * MIN), m(40));
        assert_eq!(remaining(Some(45 * MIN), 50 * MIN), None);
        assert_eq!(remaining(None, 0), None);
        assert_eq!(window(&[]), None);
        assert_eq!(window(&[m(40), m(10)]), m(40));
        assert_eq!(window(&[m(40), None]), None);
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
    fn typical_span_needs_five_batches() {
        let spans: Vec<(u64, u64)> = (0..5).map(|i| (0, (10 + i) * MIN)).collect();
        assert!(typical_span(&spans[..4]).is_none());
        assert_eq!(typical_span(&spans), m(13));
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
        l.set_drain_window(m(40));
        assert!(l.drain_admits(short, m(20)));
        assert!(!l.holds_batch_work(short), "the admitted batch may run");
        assert!(!l.drain_admits(long, m(90)));
        assert!(l.holds_batch_work(long));
        // A batch already running in the project: nothing new starts there.
        l.test_set_running(busy, true);
        assert!(!l.drain_admits(busy, m(1)));
        // The window closes (the check is nearly done): a project with no batch is held again.
        l.set_drain_window(m(5));
        assert!(!l.drain_admits(short, m(20)));
        assert!(l.holds_batch_work(short));
        // The drain ends: everything is let go again.
        l.set_draining(false);
        assert!(!l.holds_batch_work(long));
    }
}
