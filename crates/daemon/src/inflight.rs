// SPDX-License-Identifier: GPL-3.0-or-later

//! A cap on the tasks a project has in flight (#1275), and the alert for an oldest task that
//! stops moving. Admission only asks for a free LLM session, and an agent parked on a check
//! holds none, so without a cap new tasks keep starting while the runners are full and their
//! checks compete with older tasks'. The cap is a work-in-progress limit, not an order: an
//! urgent task is held by it like any other, except the fix task of a frozen project's
//! known-red entry, which is what lifts the freeze (#2978). The decisions are pure; the `Daemon` methods
//! gather the facts.

use crate::daemon::Daemon;
use crate::rowreads::RowReads;
use mason_core::{ProjectId, State, Task};
use mason_engine::World;

/// Admitted and not yet landed, failed or canceled: the set the stuck-oldest alert covers.
pub fn counts(t: &Task) -> bool {
    t.state.is_step() || t.state == State::NeedsAttention
}

/// What takes a slot under `max_in_flight`: the same set minus a task waiting to land and a task
/// waiting for the owner. Neither needs an agent or adds checks (a landing task's batch runs one
/// at a time; an unanswered question runs nothing), so an unanswered question no longer stops a
/// project admitting work (#2098). Both still count in views. A task sent back to develop counts
/// again, so the count may then exceed the cap until tasks finish (#1715).
pub fn takes_slot(t: &Task) -> bool {
    state_takes_slot(t.state)
}

/// `takes_slot` by state alone.
pub fn state_takes_slot(s: State) -> bool {
    s.is_step() && s != State::Landing
}

/// `counts` by state alone.
pub fn state_counts(s: State) -> bool {
    s.is_step() || s == State::NeedsAttention
}

/// How long the cap must have been the only thing holding a queued task before the alert.
pub const CAP_ALERT_AFTER_MS: u64 = 30 * 60_000;

/// Runner capacity at one moment: nodes' `(name, free job slots)` and the `gha` pool's
/// `(used, limit)`, and how many requests wait for any resource.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runners {
    pub nodes: Vec<(String, u32)>,
    pub gha: (u32, u32),
    pub waiting: usize,
}

impl Runners {
    /// The free capacity in words, or `None` when there is none.
    pub fn free_text(&self) -> Option<String> {
        let mut parts: Vec<String> = self
            .nodes
            .iter()
            .filter(|(_, f)| *f > 0)
            .map(|(n, f)| format!("{f} free job slot(s) on {n}"))
            .collect();
        if self.gha.0 < self.gha.1 {
            parts.push(format!("{} of {} gha units in use", self.gha.0, self.gha.1));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// Is the cap-held-work alert due? The cap has held at least one queued task since `since` for
/// `after_ms`, a runner has room, and nothing waits for a resource.
pub fn cap_alert_due(
    held: usize,
    since: Option<u64>,
    now: u64,
    after_ms: u64,
    r: &Runners,
) -> bool {
    held > 0
        && since.is_some_and(|s| now.saturating_sub(s) >= after_ms)
        && r.waiting == 0
        && r.free_text().is_some()
}

/// The sentence of a task the cap would hold but a freeze lets through.
pub const FREEZE_ADMIT: &str = "admitted past the in-flight cap: fixes the freeze";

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
            .filter(|t| t.project == project && takes_slot(t))
            .count();
        (n >= cap as usize).then_some(cap)
    }

    /// The cap's hold on task `t`: [`Self::in_flight_hold`], unless the project is frozen and `t`
    /// is a fix task of the freeze (#2978).
    pub fn in_flight_hold_for(&self, w: &World, t: &Task) -> Option<u32> {
        self.in_flight_hold_with(w, t, self)
    }

    /// [`Self::in_flight_hold_for`], asking `reads` about the freeze.
    pub(crate) fn in_flight_hold_with(
        &self,
        w: &World,
        t: &Task,
        reads: &dyn RowReads,
    ) -> Option<u32> {
        let cap = self.in_flight_hold(w, t.project)?;
        if crate::redfix::is_red_fix(t) || reads.freeze_fix(w, t) {
            return None;
        }
        Some(cap)
    }

    /// Does the cap hold `t` back only for want of the freeze exception it has?
    pub fn admitted_past_cap(&self, w: &World, t: &Task) -> bool {
        self.admitted_past_cap_with(w, t, self)
    }

    /// [`Self::admitted_past_cap`], asking `reads` about the freeze.
    pub(crate) fn admitted_past_cap_with(
        &self,
        w: &World,
        t: &Task,
        reads: &dyn RowReads,
    ) -> bool {
        self.in_flight_hold(w, t.project).is_some()
            && self.in_flight_hold_with(w, t, reads).is_none()
    }

    /// What a client shows beside the cap (#2839): the project's cap (`None` when unset or 0),
    /// how many of its tasks take a slot, and how many queued tasks the cap holds now (all of
    /// them while `in_flight_hold` says the project is at the cap, none otherwise).
    pub fn in_flight_counts(&self, w: &World, project: ProjectId) -> (Option<u32>, usize, usize) {
        let cap = self
            .project(project)
            .and_then(|p| p.max_in_flight)
            .filter(|c| *c > 0);
        let taking = w
            .tasks
            .values()
            .filter(|t| t.project == project && takes_slot(t))
            .count();
        let held = if self.in_flight_hold(w, project).is_some() {
            w.tasks
                .values()
                .filter(|t| t.project == project && t.state == State::Queued)
                .count()
        } else {
            0
        };
        (cap, taking, held)
    }

    /// The cap-held-work alerts, as `(key, kind, text)`. `cap_held_since` remembers when each
    /// project's cap first held a task; it forgets a project when that stops being true, so the
    /// alert clears with it. It only informs: nothing raises the cap.
    pub fn cap_alerts(&self, w: &World, now: u64) -> Vec<(String, String, String)> {
        let runners = self.broker.runners();
        let mut out = vec![];
        // Counted before the lock is taken: the file hold asks git, and every monitor view's
        // header comes through here, so a view must not wait on another one's count.
        let counted: Vec<_> = self
            .projects()
            .into_iter()
            .map(|(pid, p)| {
                let at_cap = self.in_flight_hold(w, pid).is_some();
                let held = if at_cap {
                    // One look-up of the in-flight branch files serves every queued task.
                    let files = crate::file_hold::InFlightCache::default();
                    w.tasks
                        .values()
                        .filter(|t| {
                            t.project == pid
                                && t.state == State::Queued
                                && self.check_hold(w, t).is_none()
                                && self.file_hold_with(w, t, &files).is_none()
                        })
                        .count()
                } else {
                    0
                };
                (pid, p, held)
            })
            .collect();
        let mut since = self
            .cap_held_since
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut keep = vec![];
        for (pid, p, held) in counted {
            let Some(cap) = p.max_in_flight.filter(|c| *c > 0) else {
                continue;
            };
            if held == 0 {
                continue;
            }
            keep.push(pid);
            let first = *since.entry(pid).or_insert(now);
            if cap_alert_due(held, Some(first), now, CAP_ALERT_AFTER_MS, &runners) {
                out.push((
                    format!("in-flight-cap:{}", p.id),
                    "long_wait".into(),
                    format!(
                        "{}: the in-flight cap ({cap}) holds {held} queued task(s) while runners are free ({}) and nothing waits for a resource; `mason project set --project {} max_in_flight N` raises it",
                        p.id,
                        runners.free_text().unwrap_or_default(),
                        p.id
                    ),
                ));
            }
        }
        since.retain(|k, _| keep.contains(k));
        out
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
    fn a_task_waiting_to_land_takes_no_slot_but_is_still_in_flight() {
        for s in [
            State::Exploring,
            State::Developing,
            State::Testing,
            State::Review,
        ] {
            assert!(state_takes_slot(s) && state_counts(s), "{s:?}");
        }
        for s in [State::Landing, State::NeedsAttention] {
            assert!(!state_takes_slot(s) && state_counts(s), "{s:?}");
        }
        for s in [State::Queued, State::Landed, State::Failed, State::Canceled] {
            assert!(!state_takes_slot(s), "{s:?}");
        }
    }

    fn free() -> Runners {
        Runners {
            nodes: vec![("marmot".into(), 2)],
            gha: (14, 14),
            waiting: 0,
        }
    }

    #[test]
    fn the_cap_alert_needs_every_condition() {
        let (since, now, after) = (Some(0), 2_000, 1_000);
        assert!(cap_alert_due(1, since, now, after, &free()));
        // Each condition false alone.
        assert!(!cap_alert_due(0, since, now, after, &free()));
        assert!(!cap_alert_due(1, None, now, after, &free()));
        assert!(!cap_alert_due(1, since, 999, after, &free()));
        let mut busy = free();
        busy.waiting = 1;
        assert!(!cap_alert_due(1, since, now, after, &busy));
        let mut full = free();
        full.nodes = vec![("marmot".into(), 0)];
        assert!(!cap_alert_due(1, since, now, after, &full));
        // A gha pool below its limit is free capacity too.
        full.gha = (13, 14);
        assert!(cap_alert_due(1, since, now, after, &full));
    }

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
