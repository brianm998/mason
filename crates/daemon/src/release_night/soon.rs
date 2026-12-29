// SPDX-License-Identifier: GPL-3.0-or-later

//! Recompute the project's next likely landing on each tick. The planner applies
//! the deadline separately for each train.

use crate::{daemon::Daemon, landing, landing_eta, landing_hold};
use mason_core::{Activity, LandedOutcome, ProjectId, State, Task, TaskId, WaitReason};
use mason_engine::World;

fn eligible(d: &Daemon, t: &Task) -> bool {
    !t.paused
        && t.blockers.is_empty()
        && t.decision.is_none()
        && !matches!(
            t.activity,
            Activity::Held(_)
                | Activity::Paused
                | Activity::Waiting(WaitReason::Owner | WaitReason::NotBefore(_))
        )
        && landing_hold::of(d, t.id).is_none()
}

/// One sample per merge, from its final visit to the state.
fn typical(recent: &[&Task], state: State) -> Option<u64> {
    let samples: Vec<_> = recent
        .iter()
        .filter_map(|t| {
            let entered = t.state_log.iter().rfind(|m| m.state == state)?;
            t.state_entered_at.0.checked_sub(entered.at.0)
        })
        .collect();
    if samples.len() < 5 {
        return None;
    }
    mason_core::introspect::median(samples)
}

fn ids(s: &str) -> impl Iterator<Item = u64> + '_ {
    s.split(',').filter_map(|id| id.parse().ok())
}

/// (Absolute finish in ms, ticket number), breaking ties by ticket number.
pub(super) fn of(
    d: &Daemon,
    w: &World,
    pid: ProjectId,
    project: &str,
    now: u64,
) -> Option<(u64, u64)> {
    let tasks = || w.tasks.values().filter(|t| t.project == pid);
    let mut recent: Vec<_> = tasks()
        .filter(|t| t.state == State::Landed && t.landed == Some(LandedOutcome::Merged))
        .collect();
    recent.sort_unstable_by_key(|t| std::cmp::Reverse((t.state_entered_at.0, t.id)));
    recent.truncate(40);
    let mut estimates = Vec::new();
    for state in [State::Review, State::Testing] {
        let Some(ms) = typical(&recent, state) else {
            continue;
        };
        for t in tasks().filter(|t| t.state == state && eligible(d, t)) {
            let elapsed = now.saturating_sub(t.state_entered_at.0);
            estimates.push((now.saturating_add(ms.saturating_sub(elapsed)), t.id.0));
        }
    }

    let landing_task = |id: &u64| {
        w.tasks
            .get(&TaskId(*id))
            .is_some_and(|t| t.project == pid && t.state == State::Landing && eligible(d, t))
    };
    let mut running = Vec::new();
    let mut runs = None;
    for b in d
        .store
        .batches(Some(project), 200)
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.finished_at.is_none())
    {
        let Ok(held) = d.store.batch_held_back(b.id) else {
            continue;
        };
        let members: Vec<_> = ids(&b.tasks)
            .filter(|id| {
                !ids(&b.landed).chain(ids(&b.parked)).any(|n| n == *id)
                    && !held.iter().any(|h| h.task == *id)
            })
            .collect();
        let Ok(rows) = d.store.batch_steps(b.id) else {
            continue;
        };
        let entries = landing::step_entries(&rows);
        let suites = match mason_core::landing_step::current(&entries) {
            Some(step) if step.step == mason_core::landing_step::StepId::Suites => {
                crate::batch_progress::collect(
                    d,
                    project,
                    b.id,
                    &members,
                    step.entered_ms,
                    runs.get_or_insert_with(|| crate::running::runs(d, w)),
                )
                .suites
            }
            _ => vec![],
        };
        if let Some(ms) =
            landing_eta::estimate_batch(d, &b, &entries, &suites, now).and_then(|e| e.green_ms)
        {
            running.push(ms);
            if let Some(id) = members.into_iter().filter(landing_task).min() {
                estimates.push((now.saturating_add(ms), id));
            }
        }
    }
    let groups = landing::planned_groups(d, pid);
    if !groups.is_empty() {
        let kinds = landing::group_kinds(d, pid, &groups);
        if let Some(times) = landing_eta::queue_times(d, project, &kinds, &running, now) {
            for (group, (at, _)) in groups.iter().zip(times) {
                if let Some(id) = group.tasks.iter().copied().filter(landing_task).min() {
                    estimates.push((at, id));
                }
            }
        }
    }
    estimates.into_iter().min()
}
