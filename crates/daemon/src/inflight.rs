// SPDX-License-Identifier: GPL-3.0-or-later

//! A cap on the tasks a project has in flight (#1275), and the alert for an oldest task that
//! stops moving. Admission only asks for a free LLM session, and an agent parked on a check
//! holds none, so without a cap new tasks keep starting while the runners are full and their
//! checks compete with older tasks'. The cap is a work-in-progress limit, not an order: an
//! urgent task is held by it like any other. The decisions are pure; the `Daemon` methods
//! gather the facts.

use crate::daemon::Daemon;
use mason_core::{ProjectId, State, Task};
use mason_engine::World;

/// Admitted and not yet landed, failed or canceled.
pub fn counts(t: &Task) -> bool {
    t.state.is_step() || t.state == State::NeedsAttention
}

/// The cap's sentence, as shown in place of a wait for a session.
pub fn sentence(cap: u32) -> String {
    format!("Held: at the in-flight cap ({cap})")
}

/// One in-flight task for the stuck check: id, priority, first admission, and when it last
/// changed state (a finished step moves it).
pub type Row = (u64, u8, u64, u64);

/// The oldest task of a priority that has not moved for `after_ms` while a younger task of the
/// same priority has: `(priority, task, ms since it moved)`, one per priority.
pub fn stuck_oldest(rows: &[Row], now: u64, after_ms: u64) -> Vec<(u8, u64, u64)> {
    if after_ms == 0 {
        return vec![];
    }
    let mut out = vec![];
    let mut prios: Vec<u8> = rows.iter().map(|r| r.1).collect();
    prios.sort_unstable();
    prios.dedup();
    for p in prios {
        let of: Vec<&Row> = rows.iter().filter(|r| r.1 == p).collect();
        let Some(oldest) = of.iter().min_by_key(|r| (r.2, r.0)) else {
            continue;
        };
        let idle = now.saturating_sub(oldest.3);
        let younger_moved = of
            .iter()
            .any(|r| (r.2, r.0) > (oldest.2, oldest.0) && now.saturating_sub(r.3) < after_ms);
        if idle >= after_ms && younger_moved {
            out.push((p, oldest.0, idle));
        }
    }
    out
}

impl Daemon {
    /// The project's cap and how many of its tasks are in flight, when it is at the cap.
    pub fn in_flight_hold(&self, w: &World, project: ProjectId) -> Option<u32> {
        let cap = self.project(project)?.max_in_flight.filter(|c| *c > 0)?;
        let n = w
            .tasks
            .values()
            .filter(|t| t.project == project && counts(t))
            .count();
        (n >= cap as usize).then_some(cap)
    }

    /// The stuck-oldest alerts, as `(key, kind, text)`.
    pub fn stuck_alerts(&self, w: &World, now: u64) -> Vec<(String, String, String)> {
        let mut out = vec![];
        for (pid, p) in self.projects() {
            if p.stuck_after_h == 0 {
                continue;
            }
            let rows: Vec<Row> = w
                .tasks
                .values()
                .filter(|t| t.project == pid && counts(t))
                .map(|t| {
                    (
                        t.id.0,
                        t.priority as u8,
                        t.started_at.unwrap_or(t.enqueued_at).0,
                        t.state_entered_at.0,
                    )
                })
                .collect();
            for (prio, id, idle) in stuck_oldest(&rows, now, p.stuck_after_h * 3_600_000) {
                out.push((
                    format!("stuck-oldest:{}:{prio}", p.id),
                    "long_wait".into(),
                    format!(
                        "Task #{id}, the oldest in flight at its priority in {}, has not finished a step in {} h while younger ones did",
                        p.id,
                        idle / 3_600_000
                    ),
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const H: u64 = 3_600_000;

    #[test]
    fn the_oldest_that_stopped_while_younger_moved_is_stuck() {
        // task 1 (oldest) last moved 8 h ago; task 2 moved 1 h ago.
        let now = 20 * H;
        let r = stuck_oldest(
            &[(1, 2, 100, now - 8 * H), (2, 2, 200, now - H)],
            now,
            6 * H,
        );
        assert_eq!(r, vec![(2, 1, 8 * H)]);
    }

    #[test]
    fn nothing_when_the_oldest_moved_or_nobody_younger_did() {
        let now = 20 * H;
        assert!(stuck_oldest(
            &[(1, 2, 100, now - H), (2, 2, 200, now - 9 * H)],
            now,
            6 * H
        )
        .is_empty());
        assert!(stuck_oldest(
            &[(1, 2, 100, now - 8 * H), (2, 2, 200, now - 9 * H)],
            now,
            6 * H
        )
        .is_empty());
        assert!(stuck_oldest(&[(1, 2, 100, now - 8 * H)], now, 6 * H).is_empty());
        // Another priority's younger task does not count; 0 turns it off.
        assert!(stuck_oldest(
            &[(1, 2, 100, now - 8 * H), (2, 3, 200, now - H)],
            now,
            6 * H
        )
        .is_empty());
        assert!(stuck_oldest(&[(1, 2, 100, now - 8 * H), (2, 2, 200, now - H)], now, 0).is_empty());
    }
}
