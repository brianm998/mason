// SPDX-License-Identifier: GPL-3.0-or-later

//! The facts behind the restart rule (decision 1447), gathered for one task and judged by the
//! pure [`mason_core::restart::judge`]. `retry_task` asks here, so the monitors, the command
//! line, agents and the daemon's own retries are held to one rule. No health finding is read.

use crate::daemon::{now_ms, Daemon};
use mason_core::restart::{self, Actor, Batch, Facts};
use mason_core::{Activity, State, Task, TaskId, WaitReason, APPROVAL_WAIT};
use mason_engine::World;
use mason_step_host::registry::{HostState, Registry};
use std::sync::Arc;

/// May `actor` retry or restart `t` now? `Err` says which fact refuses it.
pub fn check(d: &Arc<Daemon>, w: &World, t: &Task, actor: Actor) -> Result<(), String> {
    check_at(d, w, t, actor, now_ms())
}

/// [`check`] with the clock given.
pub fn check_at(
    d: &Arc<Daemon>,
    w: &World,
    t: &Task,
    actor: Actor,
    now: u64,
) -> Result<(), String> {
    // Nothing to gather for a task that has stopped: it is retried whatever else is true.
    if matches!(t.state, State::Failed | State::NeedsAttention) {
        return Ok(());
    }
    restart::judge(actor, &facts_at(d, w, t, now))
}

/// What is true of `t` now.
pub fn facts(d: &Daemon, w: &World, t: &Task) -> Facts {
    facts_at(d, w, t, now_ms())
}

/// [`facts`] with the clock given, so the sweep (and a test) can drive it.
pub fn facts_at(d: &Daemon, w: &World, t: &Task, now: u64) -> Facts {
    let batch = d.landing.in_batch(t.id).then(|| batch_of(d, t));
    let queued_to_land = d.landing.queued(t.project).contains(&t.id);
    let waiting = waiting(d, t);
    let live = live(d, w, t.id, now);
    // How long a testing step has had nothing behind it: its open run's age (#3297).
    let silent_ms = if t.state == State::Testing && waiting.is_none() && live.is_none() {
        w.open_run(t.id)
            .and_then(|r| w.step_runs.get(&r))
            .map_or(0, |r| now.saturating_sub(r.started_at.0))
    } else {
        0
    };
    Facts {
        task: t.id.0,
        state: t.state,
        batch,
        queued_to_land,
        waiting,
        approval: t.state == State::Testing
            && t.activity == Activity::Waiting(WaitReason::On(APPROVAL_WAIT.into())),
        live,
        silent_ms,
        silent_limit_ms: d.cfg.health.limits.stuck_min_ms,
    }
}

pub(crate) fn batch_of(d: &Daemon, t: &Task) -> Batch {
    let row = d.project(t.project).and_then(|p| {
        d.store
            .batches(Some(p.id.as_str()), 50)
            .unwrap_or_default()
            .into_iter()
            .find(|b| {
                b.finished_at.is_none()
                    && b.tasks.split(',').any(|x| x.trim().parse() == Ok(t.id.0))
            })
    });
    match row {
        Some(b) => Batch {
            id: Some(b.id),
            phase: b.phase,
        },
        None => Batch {
            id: None,
            phase: "forming".into(),
        },
    }
}

/// The wait for capacity or for another task that `t` is in.
pub(crate) fn waiting(d: &Daemon, t: &Task) -> Option<String> {
    let others = |ids: &mut dyn Iterator<Item = &TaskId>| {
        ids.map(|b| format!("#{}", b.0))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Activity::Held(on) = &t.activity {
        return Some(format!("on {}", others(&mut on.iter())));
    }
    if t.state == State::Queued {
        return Some(if t.blockers.is_empty() {
            "for a free slot".into()
        } else {
            format!("on {}", others(&mut t.blockers.iter()))
        });
    }
    if !t.state.is_step() {
        return None;
    }
    if let Some(on) = d.broker.waits_snapshot().get(&t.id) {
        return Some(format!("for capacity ({on})"));
    }
    if let Some((on, _)) = d.broker.run_waits_snapshot().get(&t.id) {
        return Some(format!("for capacity (its `mason run`: {on})"));
    }
    if let Some(on) = pool_wait(&d.cfg.hosts_dir(), t.id.0) {
        return Some(on);
    }
    match &t.activity {
        Activity::Waiting(WaitReason::Slot) => Some("for a free slot".into()),
        Activity::Waiting(WaitReason::On(on))
            if mason_core::health::provider_pause_of(on).is_some() =>
        {
            Some(format!("on a paused provider ({on})"))
        }
        Activity::Waiting(WaitReason::On(on))
            if crate::landing_hold::of(d, t.id).is_some()
                && on.starts_with("held from landing") =>
        {
            Some(format!("on the owner ({on})"))
        }
        Activity::Waiting(WaitReason::On(on)) if on != APPROVAL_WAIT => {
            Some(format!("for capacity ({on})"))
        }
        _ => None,
    }
}

/// The wait of `task` for a runner pool unit, or for a place when its suite was given back on a
/// coordinator-only Mac (#3189).
pub(crate) fn pool_wait(hosts_dir: &std::path::Path, task: u64) -> Option<String> {
    crate::remote_runs::pool_waiting(hosts_dir, task)
        .then(|| "for a place (node or GitHub runner)".to_string())
}

/// The run of `task` that is alive: one open on a node or GitHub, or an agent or command that
/// has shown progress within `[health] host_silent` (a run's progress, or its host's output), or
/// a command host whose processes used CPU within it.
fn live(d: &Daemon, w: &World, task: TaskId, now: u64) -> Option<String> {
    let hosts_dir = d.cfg.hosts_dir();
    if let Some(r) =
        crate::remote_runs::running_of(&hosts_dir, task.0, now, d.cfg.health.limits.stuck_min_ms)
    {
        return Some(r);
    }
    let hosts: Vec<_> = Registry::new(hosts_dir)
        .scan()
        .unwrap_or_default()
        .into_iter()
        .filter(|h| h.state == HostState::Running)
        .filter(|h| crate::sweep::parse_host_id(&h.info.id).is_some_and(|(t, _)| t == task.0))
        .collect();
    if hosts.is_empty() && !d.has_job_for_task(task) {
        return None;
    }
    // The newest sign of life: the run's start, a change of a progress figure or message, a
    // host's output. An answered poll of the step host is not one: the host is alive while it
    // waits on a node or GitHub, with no job behind it (#3148).
    let started = w
        .open_run(task)
        .and_then(|r| w.step_runs.get(&r))
        .map(|r| r.started_at.0);
    let progress = crate::never_polled::life_ms(&d.progress_of_task(task), false);
    let output = hosts
        .iter()
        .filter_map(|h| {
            let m = std::fs::metadata(h.info.dir.join("journal")).ok()?;
            let at = m.modified().ok()?;
            let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(since.as_millis() as u64)
        })
        .max();
    let last = started.max(progress).max(output)?;
    let quiet = now.saturating_sub(last);
    if quiet >= d.cfg.health.limits.host_silent_ms {
        // Silent, but working: a test program may write nothing until it ends.
        let worked = hosts
            .iter()
            .filter_map(|h| d.host_cpu.worked_at(&h.info.id))
            .max()?;
        let idle = now.saturating_sub(worked);
        return (idle < d.cfg.health.limits.host_silent_ms).then(|| {
            format!(
                "a command host whose processes used CPU {} min ago",
                idle / 60_000
            )
        });
    }
    let what = if hosts.iter().any(|h| crate::hung::is_agent_host(&h.info.id)) {
        "an agent step"
    } else if hosts.is_empty() {
        "a running step"
    } else {
        "a command host"
    };
    Some(format!(
        "{what} that showed progress {} min ago",
        quiet / 60_000
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_idle_note_is_not_life() {
        use crate::never_polled::{life_ms, IDLE_NOTE};
        use mason_core::progress::Progress;

        let mut idle = Progress::default();
        idle.set_message(&format!("{IDLE_NOTE}cargo; step open 343 min"), 100);
        assert_eq!(life_ms(std::slice::from_ref(&idle), false), None);
        let mut real = Progress::default();
        real.report_done("tests", 3, 40);
        real.heartbeat(90, 30);
        assert_eq!(life_ms(&[real, idle], false), Some(40));
    }

    #[test]
    fn a_suite_given_back_on_a_coordinator_is_a_wait() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(super::pool_wait(dir.path(), 3189), None);
        let g = crate::remote_runs::waiting_at(dir.path(), 3189, "test_step", "place:cargo");
        assert!(super::pool_wait(dir.path(), 3189).is_some());
        assert_eq!(super::pool_wait(dir.path(), 1), None, "keyed by the task");
        drop(g);
        assert_eq!(super::pool_wait(dir.path(), 3189), None);
    }
}
