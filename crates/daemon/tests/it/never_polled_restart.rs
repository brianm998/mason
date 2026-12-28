// SPDX-License-Identifier: GPL-3.0-or-later

//! #2971: a test step whose only GitHub run was never polled is restarted by the sweep, once. The
//! clock is driven: the sweep pass takes `now`, so nothing here waits for a duration.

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

fn go_out(d: &Arc<Daemon>, t: TaskId, id: &str) {
    mason_daemon::remote_runs::started(
        &d.cfg.hosts_dir(),
        id,
        &format!("task {}", t.0),
        "test_step",
        "u",
        "ubuntu-latest",
        1,
        &d.cfg.hosts_dir().join(format!("{id}.remote")),
        3_600_000,
    );
}

/// A clock past the limit after which a never-polled run counts as dead.
fn late(d: &Arc<Daemon>) -> u64 {
    mason_daemon::daemon::now_ms() + d.cfg.health.limits.stuck_min_ms + 60_000
}

fn pass(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let w = d.world().unwrap();
    mason_daemon::never_polled::pass(d, &w, now)
}

#[test]
fn a_never_polled_github_run_past_the_limit_restarts_its_step_once() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    go_out(&d, t, &format!("t{}r1-u", t.0));
    // Not yet past the limit: nothing happens.
    assert!(pass(&d, mason_daemon::daemon::now_ms()).is_empty());
    assert_eq!(test_runs(&d, t), before);
    let now = late(&d);
    assert_eq!(pass(&d, now), vec![t.0]);
    wait_for("the step to run again", 60, || test_runs(&d, t) > before);
    let since = now.saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    let said = d.store.auto_retry_reasons_since(t.0, since).unwrap();
    assert_eq!(said, vec![mason_daemon::never_polled::REASON.to_string()]);
}

#[test]
fn a_polled_run_is_never_restarted_by_the_sweep() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    go_out(&d, t, &format!("t{}r1-u", t.0));
    let id = format!("t{}r1-u", t.0);
    let now = late(&d);
    mason_daemon::remote_runs::polled(&d.cfg.hosts_dir().join(format!("{id}.remote")), None, now);
    assert!(pass(&d, now).is_empty());
    assert_eq!(test_runs(&d, t), before);
    assert_eq!(state_of(&d, t), State::Testing);
}

#[test]
fn a_second_never_polled_run_in_one_attempt_raises_stuck_host() {
    let (_s, d, t, _gate) = testing();
    go_out(&d, t, &format!("t{}r1-u", t.0));
    let now = late(&d);
    assert_eq!(pass(&d, now), vec![t.0]);
    let after_first = test_runs(&d, t);
    wait_for("the step to run again", 60, || {
        test_runs(&d, t) > after_first - 1 && state_of(&d, t) == State::Testing
    });
    go_out(&d, t, &format!("t{}r2-u", t.0));
    // The sweep leaves it: the daemon already restarted this attempt once.
    assert!(pass(&d, now + 1).is_empty());
    assert_eq!(state_of(&d, t), State::Testing);
    // And the silent-host finding is still the way it is raised.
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

#[test]
fn a_never_polled_restart_is_automatic() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    go_out(&d, t, &format!("t{}r1-u", t.0));
    assert_eq!(pass(&d, late(&d)), vec![t.0]);
    wait_for("the step to run again", 60, || test_runs(&d, t) > before);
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
