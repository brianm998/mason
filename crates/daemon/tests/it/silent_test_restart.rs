// SPDX-License-Identifier: GPL-3.0-or-later

//! A test step open past `stuck_min` with no run open and no wait is restarted by the sweep, once
//! (#3078). The clock is driven: the pass takes `now`, so nothing here waits for a duration.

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
        gate.path().join("go").display(), owner = std::process::id()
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

#[test]
fn a_second_silence_in_the_same_attempt_is_left_to_health() {
    let (_s, d, t, _gate) = testing();
    let now = late(&d);
    assert_eq!(pass(&d, now), vec![t.0]);
    let after_first = test_runs(&d, t);
    wait_for("the step to run again", 60, || {
        test_runs(&d, t) > after_first - 1 && state_of(&d, t) == State::Testing
    });
    let again = pass(&d, now + 2 * 3_600_000);
    assert!(again.is_empty());
    assert_eq!(state_of(&d, t), State::Testing);
    let x = mason_core::health::Facts {
        silent_hosts: vec![(t.0, 3 * 3_600_000)],
        ..Default::default()
    };
    assert!(
        mason_core::health::judge(&x, &mason_core::health::Limits::default())
            .iter()
            .any(|f| f.key == format!("stuck:host:{}", t.0))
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
    assert!(!retried.is_empty() && retried.iter().all(|a| *a), "{retried:?}");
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
