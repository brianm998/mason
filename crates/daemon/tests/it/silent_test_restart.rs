// SPDX-License-Identifier: GPL-3.0-or-later

//! A test step open past `stuck_min` with no run open and no wait is restarted by the sweep, once
//! per attempt and at most four times per task in the retry window (#3078, #3740). The clock is driven: the pass takes `now`, so nothing here waits for a duration.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use std::sync::Arc;
use support::*;

/// A task held in its test step (the suite waits for a file the test never makes).
fn testing() -> (Scratch, Arc<Daemon>, TaskId, tempfile::TempDir) {
    let gate = tempfile::tempdir().unwrap();
    let cmd = format!(
        "while [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.05; done; test -f hello.txt",
        gate.path().join("go").display(),
        owner = std::process::id()
    );
    let s = Scratch::new(&cmd, happy_script());
    let d = s.start();
    let t = file_task(&d, "held in test");
    wait_for("the test step", 60, || state_of(&d, t) == State::Testing);
    (s, d, t, gate)
}

fn test_runs(d: &Arc<Daemon>, t: TaskId) -> usize {
    let w = d.world().unwrap();
    w.step_runs
        .values()
        .filter(|r| r.task == t && r.step == State::Testing)
        .count()
}

/// A clock past both the stuck limit and the host-silence limit.
fn late(d: &Arc<Daemon>) -> u64 {
    let l = &d.cfg.health.limits;
    mason_daemon::daemon::now_ms() + l.stuck_min_ms.max(l.host_silent_ms) + 60_000
}

fn pass(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let w = d.world().unwrap();
    mason_daemon::never_polled::silent_pass(d, &w, now)
}

fn said(d: &Arc<Daemon>, t: TaskId, now: u64) -> Vec<String> {
    let since = now.saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    d.store.auto_retry_reasons_since(t.0, since).unwrap()
}

#[test]
fn a_silent_test_step_with_nothing_open_is_restarted_once() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    // Not yet past the limit: nothing happens.
    assert!(pass(&d, mason_daemon::daemon::now_ms()).is_empty());
    assert_eq!(test_runs(&d, t), before);
    let now = late(&d);
    assert_eq!(pass(&d, now), vec![t.0]);
    wait_for("the step to run again", 60, || test_runs(&d, t) > before);
    assert_eq!(
        said(&d, t, now),
        vec![mason_daemon::never_polled::SILENT_REASON.to_string()]
    );
}

#[test]
fn a_test_step_with_a_live_node_run_is_left_alone() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    let id = format!("t{}r1-u", t.0);
    let record = d.cfg.hosts_dir().join(format!("{id}.remote"));
    mason_daemon::remote_runs::started(
        &d.cfg.hosts_dir(),
        &id,
        &format!("task {}", t.0),
        "test_step",
        "u",
        "ubuntu-latest",
        1,
        &record,
        3_600_000,
    );
    mason_daemon::remote_runs::polled(&record, None, 1);
    assert!(pass(&d, late(&d)).is_empty());
    assert_eq!(test_runs(&d, t), before);
    assert_eq!(state_of(&d, t), State::Testing);
}

#[test]
fn a_test_step_waiting_for_a_runner_is_left_alone() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    let _wait = mason_daemon::remote_runs::waiting(&d, t.0, "test_step", "u");
    assert!(pass(&d, late(&d)).is_empty());
    assert_eq!(test_runs(&d, t), before);
    assert_eq!(state_of(&d, t), State::Testing);
}

/// The id of the step host that runs the task's test command.
fn test_host(d: &Arc<Daemon>, t: TaskId) -> String {
    let reg = mason_step_host::registry::Registry::new(d.cfg.hosts_dir());
    let prefix = format!("t{}r", t.0);
    let mut id = None;
    wait_for("the test step's host", 60, || {
        id = reg
            .scan()
            .unwrap_or_default()
            .into_iter()
            .filter(|h| h.state == mason_step_host::registry::HostState::Running)
            .map(|h| h.info.id)
            .find(|i| i.starts_with(&prefix) && i.contains("-test"));
        id.is_some()
    });
    id.unwrap()
}

/// Two readings of one process of the test host, a minute apart, the last a minute before `now`.
/// No real process has this pid.
fn read_cpu(d: &Arc<Daemon>, t: TaskId, now: u64, first_ms: u64, second_ms: u64) {
    let id = test_host(d, t);
    d.host_cpu
        .observe(&id, &[(u32::MAX, first_ms)], now - 120_000);
    d.host_cpu
        .observe(&id, &[(u32::MAX, second_ms)], now - 60_000);
}

#[test]
fn a_quiet_test_step_whose_processes_work_is_left_alone() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    let now = late(&d);
    read_cpu(&d, t, now, 1_000, 31_000);
    assert!(pass(&d, now).is_empty());
    assert_eq!(test_runs(&d, t), before);
    let w = d.world().unwrap();
    let facts = mason_daemon::restartguard::facts_at(&d, &w, &w.tasks[&t], now);
    assert_eq!(
        facts.live.as_deref(),
        Some("a command host whose processes used CPU 1 min ago")
    );
}

#[test]
fn a_quiet_test_step_whose_processes_are_idle_is_restarted() {
    let (_s, d, t, _gate) = testing();
    let now = late(&d);
    read_cpu(&d, t, now, 1_000, 1_000);
    assert_eq!(pass(&d, now), vec![t.0]);
}

#[test]
fn a_test_step_waiting_for_the_owners_approval_is_left_alone() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    d.emit(EventKind::WaitStarted {
        task: t,
        on: APPROVAL_WAIT.into(),
        class: Some("approval".into()),
    })
    .unwrap();
    let now = late(&d);
    assert!(pass(&d, now).is_empty());
    assert_eq!(test_runs(&d, t), before);
    assert_eq!(state_of(&d, t), State::Testing);
    // A health session's `restart_round` is refused by the same rule.
    let w = d.world().unwrap();
    let why = mason_daemon::restartguard::check(&d, &w, &w.tasks[&t], restart::Actor::Automated)
        .unwrap_err();
    assert!(why.contains("approval"), "{why}");
    // The wait ends: the sweep acts again.
    d.emit(EventKind::WaitEnded { task: t }).unwrap();
    assert_eq!(pass(&d, now), vec![t.0]);
    wait_for("the step to run again", 60, || test_runs(&d, t) > before);
}

/// Restart the silent step and wait until the run that replaces it is open.
fn restart(d: &Arc<Daemon>, t: TaskId, now: u64) {
    let run = d.world().unwrap().open_run(t).unwrap();
    assert_eq!(pass(d, now), vec![t.0]);
    wait_for("the step to run again", 60, || {
        d.world().unwrap().open_run(t).is_some_and(|id| id != run)
            && state_of(d, t) == State::Testing
    });
}

#[test]
fn a_second_silent_attempt_is_restarted_too() {
    let (_s, d, t, _gate) = testing();
    let now = late(&d);
    restart(&d, t, now);
    restart(&d, t, now + 2 * 3_600_000);
    assert_eq!(
        said(&d, t, now),
        vec![mason_daemon::never_polled::SILENT_REASON.to_string(); 2]
    );
}

#[test]
fn the_same_attempt_is_restarted_once() {
    let (_s, d, t, _gate) = testing();
    let now = late(&d);
    // The sweep's snapshot from before the restart still shows the first attempt open.
    let snapshot = d.world().unwrap();
    restart(&d, t, now);
    let after = test_runs(&d, t);
    assert!(mason_daemon::never_polled::silent_pass(&d, &snapshot, now).is_empty());
    assert_eq!(test_runs(&d, t), after);
    assert_eq!(said(&d, t, now).len(), 1);
    // Not a refused restart: the sweep does not ask for one.
    assert!(d
        .store
        .interventions(0)
        .unwrap()
        .iter()
        .all(|i| i.kind != "silent_restart_refused"));
}

#[test]
fn the_cap_leaves_the_task_to_stuck_host() {
    let (_s, d, t, _gate) = testing();
    let now = late(&d);
    for _ in 0..mason_daemon::never_polled::SILENT_CAP {
        restart(&d, t, now);
    }
    let runs = test_runs(&d, t);
    assert!(pass(&d, now).is_empty());
    assert_eq!(test_runs(&d, t), runs);
    assert_eq!(state_of(&d, t), State::Testing);
    assert_eq!(said(&d, t, now).len(), 4);
    // The step host's job may still be starting.
    wait_for("the silent step in the health facts", 60, || {
        !mason_daemon::health::gather(&d, now)
            .silent_restarts
            .is_empty()
    });
    let gathered = mason_daemon::health::gather(&d, now);
    let x = mason_core::health::Facts {
        silent_hosts: vec![(t.0, 3 * 3_600_000)],
        silent_restarts: gathered.silent_restarts,
        ..Default::default()
    };
    let found = mason_core::health::judge(&x, &mason_core::health::Limits::default());
    let stuck = found
        .iter()
        .find(|f| f.key == format!("stuck:host:{}", t.0))
        .unwrap();
    assert!(
        stuck.summary.contains("restarted 4 times"),
        "{}",
        stuck.summary
    );
}

/// The automatic restart is not the owner's: `Retried { auto: true }`, no owner note kept and no
/// owner `retry_note` intervention (#3190).
fn assert_automatic_only(d: &Arc<Daemon>, t: TaskId) {
    let retried: Vec<bool> = d
        .store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter_map(|e| match &e.event.kind {
            EventKind::Retried { task, auto, .. } if *task == t => Some(*auto),
            _ => None,
        })
        .collect();
    assert!(
        !retried.is_empty() && retried.iter().all(|a| *a),
        "{retried:?}"
    );
    assert!(!d.task_dir(t).join("owner-notes").exists());
    assert!(d
        .store
        .interventions(0)
        .unwrap()
        .iter()
        .all(|i| !(i.kind == "retry_note" && i.task == Some(t.0))));
}

#[test]
fn a_silent_restart_is_automatic_and_leaves_no_owner_note() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    assert_eq!(pass(&d, late(&d)), vec![t.0]);
    wait_for("the step to run again", 60, || test_runs(&d, t) > before);
    assert_automatic_only(&d, t);
}
