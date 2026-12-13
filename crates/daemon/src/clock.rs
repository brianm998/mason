// SPDX-License-Identifier: GPL-3.0-or-later

//! The clock events are stamped from (task 2406, decision 2398).
//!
//! The world's clock is the largest event time, so one stamp from a wall clock that jumped
//! forward pins it in the future. Events are stamped `wall_at_start + monotonic elapsed`
//! instead: a step of the wall clock during a run moves nothing. The stamp is never raised to
//! `World::now` and never clamped, so it stays true; the reducer keeps its maximum and is not
//! touched, so replay of an existing log is unchanged.
//!
//! A start with the wall clock far from the log is alerted, not corrected: a wall clock behind
//! the world by more than [`BEHIND_BOUND_MS`] (the world clock is pinned until the wall passes
//! it, and age-based checks wait), or ahead of the last event by more than [`AHEAD_BOUND_MS`].

use crate::hostloss::utc_text;
use std::time::Instant;

/// How far the world clock may be ahead of the wall clock before it is an alert.
pub const BEHIND_BOUND_MS: u64 = 10 * 60_000;
/// How far the wall clock may be ahead of the last event at start before it is an alert (far
/// beyond any downtime to expect).
pub const AHEAD_BOUND_MS: u64 = 7 * 24 * 3_600_000;

pub struct Clock {
    wall_at_start: u64,
    started: Instant,
    ahead_note: Option<String>,
}

impl Clock {
    /// Anchor the clock at `wall` (ms since the epoch); `world_now` is the log's clock.
    pub fn new(wall: u64, world_now: u64) -> Clock {
        let ahead_note =
            (world_now > 0 && wall > world_now.saturating_add(AHEAD_BOUND_MS)).then(|| {
                format!(
                    "The clock reads {}, more than {} days after the last event in the log ({}): \
                 if that is wrong, events are being stamped with a wrong time",
                    utc_text(wall),
                    AHEAD_BOUND_MS / 86_400_000,
                    utc_text(world_now)
                )
            });
        Clock {
            wall_at_start: wall,
            started: Instant::now(),
            ahead_note,
        }
    }

    /// The stamp for `elapsed_ms` after the start (the injectable core of [`Clock::stamp`]).
    pub fn stamp_after(&self, elapsed_ms: u64) -> u64 {
        self.wall_at_start.saturating_add(elapsed_ms)
    }

    /// The stamp for an event appended now.
    pub fn stamp(&self) -> u64 {
        self.stamp_after(self.started.elapsed().as_millis() as u64)
    }

    /// The start-time alert for a wall clock far ahead of the log, if any.
    pub fn ahead_note(&self) -> Option<&str> {
        self.ahead_note.as_deref()
    }
}

/// The alert text while the world clock is ahead of the wall clock by more than the bound.
pub fn behind_text(world_now: u64, wall: u64) -> Option<String> {
    (world_now > wall.saturating_add(BEHIND_BOUND_MS)).then(|| {
        format!(
            "The event log holds a time {} that is ahead of the clock ({}): age-based checks \
             (stuck blockers, CI-watch lookback, retry and diagnosis budgets) are paused until \
             the clock catches up. New events are stamped with the real time",
            utc_text(world_now),
            utc_text(wall)
        )
    })
}

/// The owner alerts this module raises: (key, kind, text).
pub fn alerts(d: &crate::daemon::Daemon) -> Vec<(String, String, String)> {
    let mut out = vec![];
    if let Ok(w) = d.world() {
        if let Some(t) = behind_text(w.now.0, crate::daemon::now_ms()) {
            out.push(("clock:future".into(), "environment".into(), t));
        }
    }
    if let Some(t) = d.clock.ahead_note() {
        out.push(("clock:ahead".into(), "environment".into(), t.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400_000;

    #[test]
    fn a_wall_jump_during_a_run_moves_nothing() {
        let c = Clock::new(1_000_000, 900_000);
        // The wall clock may jump any way: the stamp reads only the start and the elapsed time.
        assert_eq!(c.stamp_after(0), 1_000_000);
        assert_eq!(c.stamp_after(5_000), 1_005_000);
        assert!(c.stamp_after(6_000) > c.stamp_after(5_000));
    }

    #[test]
    fn a_start_after_a_days_downtime_stamps_real_time() {
        let c = Clock::new(10 * DAY + 5, 9 * DAY);
        assert_eq!(c.stamp_after(0), 10 * DAY + 5);
        assert!(c.ahead_note().is_none());
    }

    #[test]
    fn a_wall_far_ahead_of_the_log_is_alerted_but_used() {
        let c = Clock::new(30 * DAY, DAY);
        assert_eq!(c.stamp_after(0), 30 * DAY);
        assert!(c.ahead_note().unwrap().contains("1970-01-31"));
        assert!(
            Clock::new(30 * DAY, 0).ahead_note().is_none(),
            "an empty log"
        );
    }

    #[test]
    fn a_wall_behind_the_world_names_both_times() {
        let world = 100 * DAY;
        let wall = DAY;
        let t = behind_text(world, wall).unwrap();
        assert!(
            t.contains(&utc_text(world)) && t.contains(&utc_text(wall)),
            "{t}"
        );
        assert!(t.contains("paused until the clock catches up"), "{t}");
        assert!(behind_text(wall + BEHIND_BOUND_MS, wall).is_none());
        assert!(behind_text(wall + BEHIND_BOUND_MS + 1, wall).is_some());
    }
}
