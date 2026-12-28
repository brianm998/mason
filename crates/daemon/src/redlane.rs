// SPDX-License-Identifier: GPL-3.0-or-later

//! The red pause: while a project has a live red-fix task ([`crate::redfix::is_red_fix`]), no
//! other task of the project is admitted, so the fix gets the machine and the project's queue
//! behind it. The pause is bounded: it lifts when the fix ends, fails, asks the owner or waits
//! for the owner's action, and in any case `red_pause_max_s` after the first live fix was
//! admitted (default 3 h; 0 turns the pause off), with one alert. Work already admitted goes on.
//!
//! Independently, `red_lane_max_s` gives live red fixes priority in landing in their own
//! batch. It counts from the same first admission (default 3 h). Zero disables only the
//! corresponding setting, so other work can start while the fix still lands first.
//!
//! The pure decision is [`pause_in`]; the daemon's admission and its wait text ask
//! [`hold_for`].

use mason_core::{Activity, ProjectId, State, Task, TaskId, WaitReason};
use mason_engine::World;
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::redfix::is_red_fix;

/// The default cap on each of the pause and the landing lane, in seconds.
pub const DEFAULT_MAX_S: u64 = 3 * 3600;

/// A project's red pause: which fix it waits for and when it began and lifts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pause {
    /// The live fix the project waits for (the earliest admitted).
    pub fix: TaskId,
    /// When the first live fix was admitted, in ms.
    pub since: u64,
    /// When the pause lifts by itself, in ms.
    pub lifts: u64,
}

/// Is `t` a red fix that the pause waits for: it ends nothing, fails nothing and asks the owner
/// nothing. A fix held by blockers or paused cannot move, so it does not stop others.
pub fn is_live_fix(w: &World, t: &Task) -> bool {
    // The cheap tests come first and the body scan of `is_red_fix` last: most tasks of a project
    // have ended, and the scan reads every line of the body.
    matches!(
        t.state,
        State::Queued
            | State::Exploring
            | State::Developing
            | State::Testing
            | State::Review
            | State::Landing
    ) && !t.paused
        && !w.owner_actions.contains_key(&t.id)
        && match &t.activity {
            Activity::Held(_) | Activity::Paused | Activity::Waiting(WaitReason::Owner) => false,
            // Waiting for the owner's approval is an owner wait; any other resource is not.
            Activity::Waiting(WaitReason::On(r)) => r != mason_core::APPROVAL_WAIT,
            _ => true,
        }
        && is_red_fix(t)
}

/// The live fixes of `project`, earliest admitted first.
fn live_fixes(w: &World, project: ProjectId) -> Vec<&Task> {
    let mut v: Vec<&Task> = w
        .tasks
        .values()
        .filter(|t| t.project == project && is_live_fix(w, t))
        .collect();
    v.sort_by_key(|t| (t.started_at.map_or(u64::MAX, |s| s.0), t.id));
    v
}

/// The project's pause at `now`: `None` when it has no live fix, the cap is 0 or the cap has
/// passed (see [`past_cap`] for that case).
pub fn pause_in(w: &World, project: ProjectId, cap_s: u64, now: u64) -> Option<Pause> {
    let p = pause_unbounded(w, project, cap_s, now)?;
    (now < p.lifts).then_some(p)
}

/// The pause as it began, whether or not its cap has passed.
fn pause_unbounded(w: &World, project: ProjectId, cap_s: u64, now: u64) -> Option<Pause> {
    if cap_s == 0 {
        return None;
    }
    let fixes = live_fixes(w, project);
    let first = fixes.first()?;
    // A fix not yet admitted starts the clock now.
    let since = fixes
        .iter()
        .filter_map(|t| t.started_at.map(|s| s.0))
        .min()
        .unwrap_or(now);
    Some(Pause {
        fix: first.id,
        since,
        lifts: since.saturating_add(cap_s.saturating_mul(1000)),
    })
}

/// The pause that has run past its cap while its fix is still live: the owner is told once.
pub fn past_cap(w: &World, project: ProjectId, cap_s: u64, now: u64) -> Option<Pause> {
    pause_unbounded(w, project, cap_s, now).filter(|p| now >= p.lifts)
}

/// Does a red fix waiting in landing hold the rest of the landing queue? Only one of `waiting`
/// that the pause counts as live (it fails nothing, asks the owner nothing, waits for no
/// approval), that `frozen_out` does not hold back, within the landing lane limit (`lane_max_s` 0:
/// never). A red fix that cannot move never holds the queue.
pub fn fix_holds_landing(
    w: &World,
    project: ProjectId,
    lane_max_s: u64,
    now: u64,
    waiting: &[TaskId],
    frozen_out: &dyn Fn(TaskId) -> bool,
) -> bool {
    if pause_in(w, project, lane_max_s, now).is_none() {
        return false;
    }
    waiting.iter().any(|id| {
        w.tasks
            .get(id)
            .is_some_and(|t| t.project == project && is_live_fix(w, t))
            && !frozen_out(*id)
    })
}

/// The wait text a held task shows.
pub fn sentence(p: &Pause) -> String {
    format!(
        "waits: red pause for fix #{} (since {}, lifts by {})",
        p.fix.0,
        crate::node_doctor::hhmm(p.since / 1000),
        crate::node_doctor::hhmm(p.lifts / 1000)
    )
}

/// The pause that holds queued task `t` back, if one does. A red fix, an owner-action task
/// and a task already started are never held.
pub fn hold_for(d: &Daemon, w: &World, t: &Task, now: u64) -> Option<Pause> {
    if t.state != State::Queued || is_red_fix(t) || w.owner_actions.contains_key(&t.id) {
        return None;
    }
    let p = d.project(t.project)?;
    let pause = pause_in(w, t.project, p.red_pause_max_s, now)?;
    // A base tip proved green has nothing to pause for (#4318): the fix of an exit script no
    // landed change picked does not hold the project's work.
    (!crate::base_verdict::tip_is_green(d, p)).then_some(pause)
}

/// The pause per project for `mason resources` and the monitor: projects with one now.
pub fn view(d: &Daemon, w: &World, now: u64) -> Vec<Value> {
    d.projects()
        .into_iter()
        .filter_map(|(pid, p)| {
            let pause = pause_in(w, pid, p.red_pause_max_s, now)?;
            if crate::base_verdict::tip_is_green(d, p) {
                return None;
            }
            Some(json!({
                "project": p.id,
                "fix_task": pause.fix.0,
                "since": pause.since,
                "lifts": pause.lifts,
                "text": sentence(&pause),
            }))
        })
        .collect()
}

/// The alerts: one per project whose pause ran out its cap with the fix still live.
pub fn alerts(d: &Daemon, w: &World, now: u64) -> Vec<(String, String, String)> {
    d.projects()
        .into_iter()
        .filter_map(|(pid, p)| {
            let pause = past_cap(w, pid, p.red_pause_max_s, now)?;
            if crate::base_verdict::tip_is_green(d, p) {
                return None;
            }
            Some((
                format!("red-pause-lifted:{}", p.id),
                "long_wait".to_string(),
                format!(
                    "{}: red-fix #{} is still not on the base after {} h. The red pause lifted and other tasks are admitted again (`red_pause_max_s`). Landing priority is controlled separately by `red_lane_max_s`.",
                    p.id,
                    pause.fix.0,
                    now.saturating_sub(pause.since) / 3_600_000
                ),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redfix::mark_line;
    use mason_core::{Priority, Timestamp, TrustSource};
    use std::collections::{BTreeMap, BTreeSet};

    fn task(id: u64, state: State, body: &str) -> Task {
        Task {
            approved_text: None,
            id: TaskId(id),
            project: ProjectId(1),
            title: String::new(),
            body: body.to_string(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            enqueued_at: Timestamp(0),
            state_entered_at: Timestamp(0),
            state,
            activity: Activity::Waiting(WaitReason::Slot),
            landed: None,
            explored: false,
            blockers: BTreeSet::new(),
            needed: BTreeSet::new(),
            not_before: None,
            paused: false,
            failures: 0,
            attempts: BTreeMap::new(),
            decision: None,
            cancel_keeps_branch: false,
            failure: None,
            failure_class: None,
            failure_cause: None,
            def: String::new(),
            step: String::new(),
            step_attempts: BTreeMap::new(),
            route: None,
            explore_returns: 0,
            approved: false,
            force_explore: false,
            refine: None,
            split_into: vec![],
            started_at: None,
            state_log: vec![],
        }
    }

    #[test]
    fn only_a_task_that_has_not_ended_is_a_live_fix() {
        let w = World::new();
        let body = format!("red\n{}\n", mark_line("lint@0123456789"));
        assert!(is_live_fix(&w, &task(1, State::Queued, &body)));
        assert!(is_live_fix(&w, &task(2, State::Developing, &body)));
        for state in [State::Landed, State::Failed, State::Canceled] {
            assert!(!is_live_fix(&w, &task(3, state, &body)), "{state:?}");
        }
        // Not a red fix at all, whatever its state.
        assert!(!is_live_fix(&w, &task(4, State::Queued, "plain work\n")));
        // A paused fix cannot move.
        let mut paused = task(5, State::Queued, &body);
        paused.paused = true;
        assert!(!is_live_fix(&w, &paused));
    }
}
