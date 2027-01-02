// SPDX-License-Identifier: GPL-3.0-or-later

//! A test step whose only GitHub run was never polled (#2971). A poll runs in the step host, so a
//! run never polled after `stuck_min_ms` has none behind it: `running_of` already drops it, and
//! the restart guard allows the restart. Waiting for a health session to notice cost hours, so the
//! sweep does it: cancel the run, mark it finished and start the step again, once in the retry
//! window. A second such run in that window is left to `stuck:host`, as before. A step with no
//! run at all is [`silent_pass`]'s, which restarts it once per attempt up to [`SILENT_CAP`].

use crate::daemon::Daemon;
use mason_core::{Activity, State, StepRunId, TaskId};
use mason_engine::World;
use std::sync::Arc;

/// The reason an automatic retry is recorded with (and the note of the next round).
pub const REASON: &str = "never polled: the remote test run on GitHub was never polled, so the \
     test step was restarted to dispatch it again";

/// The reason for a run polled once and then not for `POLL_STALE_MS`.
pub const STALE_REASON: &str = "poll stale: the remote test run on GitHub was last polled long \
     ago, so it was cancelled and the test step was restarted to dispatch it again";

/// Restart each testing task whose only open runs are GitHub runs never polled and older than
/// `stuck_min_ms`, if `now` finds it free to restart and it was not restarted so before in the
/// retry window. Returns the tasks restarted.
pub fn pass(d: &Arc<Daemon>, w: &World, now: u64) -> Vec<u64> {
    let hosts = d.cfg.hosts_dir();
    let stale = d.cfg.health.limits.stuck_min_ms;
    let since = now.saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    let mut done = vec![];
    for t in w.tasks.values().filter(|t| t.state == State::Testing) {
        let mut runs = crate::remote_runs::never_polled_of(&hosts, t.id.0, now, stale);
        let mut reason = REASON;
        if runs.is_empty() {
            // Or one polled once and then silent for `POLL_STALE_MS` (#3316).
            runs = crate::remote_runs::polled_stale_of(&hosts, t.id.0, now)
                .into_iter()
                .map(|(id, rec, _)| (id, rec))
                .collect();
            reason = STALE_REASON;
        }
        if runs.is_empty() {
            continue;
        }
        // Once in the window: a second time is for `stuck:host`.
        let before = d
            .store
            .auto_retry_reasons_since(t.id.0, since)
            .unwrap_or_default();
        if before.iter().any(|r| r == reason) {
            continue;
        }
        // The guard's own facts: act only where nothing is live and nothing is waited for.
        let facts = crate::restartguard::facts_at(d, w, t, now);
        // An approval wait too, before the run is cancelled for a restart the guard would refuse.
        if facts.live.is_some() || facts.waiting.is_some() || facts.approval {
            continue;
        }
        let latest = crate::http::latest_run(w, TaskId(t.id.0));
        for (id, record) in &runs {
            if let Some(r) = record {
                crate::remote::cancel_record(d, r, "never polled or poll stale");
            }
            crate::remote_runs::finished(&hosts, id, Some("cancelled"));
        }
        let ask = crate::http::RetryAsk {
            to: Some("test".into()),
            seen: Some(latest),
            restart: true,
            message: Some(reason.into()),
            auto: true,
            ..Default::default()
        };
        // On the event clock, so `silent_pass` can tell which run the restart was made for.
        let at = d.clock.stamp();
        match crate::http::retry_task_at(d, t.id.0, ask, now) {
            Ok((to, step)) => {
                let _ = d.store.record_auto_retry(t.id.0, at, reason);
                tracing::info!(task = t.id.0, ?to, %step, "restarted a test step whose GitHub run was never polled");
                done.push(t.id.0);
            }
            Err((_, e)) => {
                tracing::warn!(task = t.id.0, error = %e.0["error"], "never-polled restart refused");
            }
        }
    }
    done
}

/// The start of the daemon's own "no job running" progress note. It is not the step's life.
pub const IDLE_NOTE: &str = "no job running for ";

/// Is this progress message the daemon's idle note?
pub fn is_idle_note(message: &str) -> bool {
    message.starts_with(IDLE_NOTE)
}

/// Latest step activity, excluding the daemon's own observations. Health counts answered
/// polls while a job runs. The restart guard always requires a change.
pub(crate) fn life_ms(
    progress: &[mason_core::progress::Progress],
    count_polls: bool,
) -> Option<u64> {
    progress
        .iter()
        .filter(|p| !is_idle_note(&p.message))
        .map(|p| {
            if count_polls {
                p.alive_ms()
            } else {
                p.last_change_ms()
            }
        })
        .max()
}

/// The reason a silent test step's automatic restart is recorded with.
pub const SILENT_REASON: &str = "silent test step: no run open and no wait, restarted";

/// The reason the restart of a testing task with no step run is recorded with.
pub const NO_RUN_REASON: &str =
    "no test run: the task was in testing with no open step run and no wait, restarted";

/// How long a testing task has no open run before its test step is started again.
pub const NO_RUN_MS: u64 = 30 * 60_000;

/// Is a step with this run and wait silent: neither live nor waiting? A step waiting for a place
/// is not (#3189).
pub(crate) fn is_silent(live: &Option<String>, waiting: &Option<String>) -> bool {
    live.is_none() && waiting.is_none()
}

/// The most silent restarts one task gets in the retry window. Past it the step is left to the
/// health findings.
pub const SILENT_CAP: usize = 4;

/// The silent restarts of `task` in the retry window that ends at `now`.
pub(crate) fn silent_restarts(d: &Daemon, task: u64, now: u64) -> usize {
    let since = now.saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    d.store
        .auto_retry_reasons_since(task, since)
        .unwrap_or_default()
        .iter()
        .filter(|r| *r == SILENT_REASON || *r == NO_RUN_REASON)
        .count()
}

/// What is known about a silent run before it is replaced, to find why it went silent: its last
/// note, and whether it had a step host's directory and a suites directory.
fn traces(d: &Daemon, task: TaskId, run: StepRunId) -> (String, bool, bool) {
    let note = d.progress_of(run.0).map(|p| p.message).unwrap_or_default();
    let prefix = format!("t{}r{}", task.0, run.0);
    // Run 1's prefix must not match run 12's hosts.
    let ours = |name: &str| {
        name.strip_prefix(&prefix)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    let host = std::fs::read_dir(d.cfg.hosts_dir()).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| ours(&e.file_name().to_string_lossy()))
    });
    let suites = d.task_dir(task).join(format!("suites-r{}", run.0)).is_dir();
    (note, host, suites)
}

/// Restart each testing task whose open test run is older than `stuck_min_ms` and which the
/// restart guard finds neither live (its host silent past `host_silent`, nothing open on a node or
/// GitHub) nor waiting (capacity, a runner, a heat-shed hold, a paused provider, approval). Once per
/// attempt, and at most [`SILENT_CAP`] times per task in the retry window: past that the task is
/// left to `stuck:host`. Returns the tasks restarted.
pub fn silent_pass(d: &Arc<Daemon>, w: &World, now: u64) -> Vec<u64> {
    let hosts = d.cfg.hosts_dir();
    let stale = d.cfg.health.limits.stuck_min_ms;
    let mut done = vec![];
    // A wait that has outlived twice the limit with no request behind it in the broker is not a
    // queue place (#3297): drop it, so the guard sees the step as silent.
    let waits = d.broker.waits_snapshot();
    crate::remote_runs::drop_orphan_waits(&hosts, now.saturating_sub(stale * 2), &|task| {
        waits.contains_key(&TaskId(task))
            || w.tasks.get(&TaskId(task)).is_some_and(|t| {
                d.project(t.project)
                    .is_some_and(|p| d.broker.task_waits_for_runner(p.id.as_str(), task))
            })
    });
    for t in w.tasks.values().filter(|t| t.state == State::Testing) {
        let Some(run) = w.open_run(t.id).and_then(|r| w.step_runs.get(&r)) else {
            continue;
        };
        if run.step != State::Testing || now.saturating_sub(run.started_at.0) < stale {
            continue;
        }
        // A never-polled GitHub run is `pass`'s to handle.
        if !crate::remote_runs::never_polled_of(&hosts, t.id.0, now, stale).is_empty()
            || !crate::remote_runs::polled_stale_of(&hosts, t.id.0, now).is_empty()
        {
            continue;
        }
        // Once per attempt: a restart recorded after this run started was made for it. The rows
        // and the run's start are both on the event clock.
        let this_attempt = d
            .store
            .auto_retry_reasons_since(t.id.0, run.started_at.0.saturating_add(1))
            .unwrap_or_default();
        if this_attempt
            .iter()
            .any(|r| r == SILENT_REASON || r == REASON || r == STALE_REASON)
            || silent_restarts(d, t.id.0, now) >= SILENT_CAP
        {
            continue;
        }
        let facts = crate::restartguard::facts_at(d, w, t, now);
        // Nothing runs while the owner is asked, and a restart would only ask again (#4418).
        if facts.approval || !is_silent(&facts.live, &facts.waiting) {
            continue;
        }
        let ask = crate::http::RetryAsk {
            to: Some("test".into()),
            seen: Some(crate::http::latest_run(w, TaskId(t.id.0))),
            restart: true,
            message: Some(SILENT_REASON.into()),
            auto: true,
            ..Default::default()
        };
        // Read before the restart, which replaces the run. The stamp is no later than the start
        // of the run the restart makes.
        let (last_note, host_file, suites_dir) = traces(d, t.id, run.id);
        let at = d.clock.stamp();
        match crate::http::retry_task_at(d, t.id.0, ask, now) {
            Ok((to, step)) => {
                let _ = d.store.record_auto_retry(t.id.0, at, SILENT_REASON);
                tracing::info!(
                    task = t.id.0,
                    ?to,
                    %step,
                    run = run.id.0,
                    %last_note,
                    host_file,
                    suites_dir,
                    "restarted a silent test step"
                );
                done.push(t.id.0);
            }
            Err((_, e)) => {
                let reason = e.0["error"].as_str().unwrap_or("unknown restart error");
                crate::attention::intervene(
                    d,
                    "silent_restart_refused",
                    Some(t.id),
                    "daemon",
                    &run.name,
                    reason,
                );
                // Only annotate the original run. A change that raced the guard must stay visible.
                d.progress_report(run.id, |p, at| {
                    if !is_idle_note(&p.message)
                        && now.saturating_sub(p.last_change_ms())
                            < d.cfg.health.limits.host_silent_ms
                    {
                        return mason_core::progress::Change::None;
                    }
                    let suite = if p.step.is_empty() { "test" } else { &p.step };
                    let quiet_min = now.saturating_sub(run.started_at.0) / 60_000;
                    let last = if p.message.is_empty() || is_idle_note(&p.message) {
                        String::new()
                    } else {
                        format!("; last progress: {}", p.message)
                    };
                    let note = format!("{IDLE_NOTE}{suite}; step open {quiet_min} min{last}");
                    p.set_message(&format!("{note}; restart refused: {reason}"), at)
                });
                tracing::warn!(task = t.id.0, error = %e.0["error"], "silent test restart refused");
            }
        }
    }
    done
}

/// Start the test step of each testing task that has had no open step run, no queue entry and
/// no wait for [`NO_RUN_MS`]: nothing else would, and [`silent_pass`] looks only at an open run.
/// Counted with the silent restarts against [`SILENT_CAP`]. Returns the tasks restarted.
pub fn unstarted_pass(d: &Arc<Daemon>, w: &World, now: u64) -> Vec<u64> {
    let mut done = vec![];
    for t in w.tasks.values().filter(|t| t.state == State::Testing) {
        // A held, paused or waiting task is not idle by mistake.
        if w.open_run(t.id).is_some() || !matches!(t.activity, Activity::Running | Activity::Idle) {
            continue;
        }
        // Since it entered testing or its last run began, whichever is later.
        let since = w
            .step_runs
            .values()
            .filter(|r| r.task == t.id)
            .map(|r| r.started_at.0)
            .fold(t.state_entered_at.0, u64::max);
        if now.saturating_sub(since) < NO_RUN_MS || silent_restarts(d, t.id.0, now) >= SILENT_CAP {
            continue;
        }
        let facts = crate::restartguard::facts_at(d, w, t, now);
        if facts.approval
            || facts.queued_to_land
            || facts.batch.is_some()
            || !is_silent(&facts.live, &facts.waiting)
        {
            continue;
        }
        let ask = crate::http::RetryAsk {
            to: Some("test".into()),
            seen: Some(crate::http::latest_run(w, TaskId(t.id.0))),
            restart: true,
            message: Some(NO_RUN_REASON.into()),
            auto: true,
            ..Default::default()
        };
        let at = d.clock.stamp();
        match crate::http::retry_task_at(d, t.id.0, ask, now) {
            Ok((to, step)) => {
                let _ = d.store.record_auto_retry(t.id.0, at, NO_RUN_REASON);
                tracing::info!(task = t.id.0, ?to, %step, "started a test step with no run");
                done.push(t.id.0);
            }
            Err((_, e)) => {
                tracing::warn!(task = t.id.0, error = %e.0["error"], "no-run restart refused");
            }
        }
    }
    done
}

#[cfg(test)]
mod give_back_tests {
    #[test]
    fn silent_pass_leaves_a_step_waiting_for_a_place() {
        let dir = tempfile::tempdir().unwrap();
        assert!(super::is_silent(
            &None,
            &crate::restartguard::pool_wait(dir.path(), 9)
        ));
        let _g = crate::remote_runs::waiting_at(dir.path(), 9, "test_step", "place:cargo");
        let waiting = crate::restartguard::pool_wait(dir.path(), 9);
        assert!(!super::is_silent(&None, &waiting));
    }
}
