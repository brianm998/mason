// SPDX-License-Identifier: GPL-3.0-or-later

//! A test step with nothing behind it after a restart is redispatched, and the owner may retry it
//! without `--restart` (#3297). The clock is driven: the pass takes `now`.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use std::sync::Arc;
use support::*;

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

fn after(d: &Arc<Daemon>, wait_limits: u64) -> u64 {
    let l = &d.cfg.health.limits;
    mason_daemon::daemon::now_ms() + l.stuck_min_ms.max(l.host_silent_ms) * wait_limits + 60_000
}

fn pass(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let w = d.world().unwrap();
    mason_daemon::never_polled::silent_pass(d, &w, now)
}

#[test]
fn step_after_restart_with_cancelled_run_is_redispatched() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    // The dead attempt's wait entry survives; no request stands behind it.
    let _wait = mason_daemon::remote_runs::waiting(&d, t.0, "test_step", "place:u");
    let now = after(&d, 2);
    assert_eq!(pass(&d, now), vec![t.0]);
    wait_for("the step to run again", 60, || test_runs(&d, t) > before);
    assert!(!mason_daemon::remote_runs::pool_waiting(
        &d.cfg.hosts_dir(),
        t.0
    ));
}

#[test]
fn silent_step_waiting_without_a_grant_is_restarted_once() {
    let (_s, d, t, _gate) = testing();
    let _wait = mason_daemon::remote_runs::waiting(&d, t.0, "test_step", "place:u");
    // A young wait is a place in a queue: left alone.
    assert!(pass(&d, after(&d, 1)).is_empty());
    let now = after(&d, 2);
    let snapshot = d.world().unwrap();
    assert_eq!(pass(&d, now), vec![t.0]);
    let runs = test_runs(&d, t);
    wait_for("the step to run again", 60, || {
        state_of(&d, t) == State::Testing && test_runs(&d, t) >= runs
    });
    assert!(
        mason_daemon::never_polled::silent_pass(&d, &snapshot, now).is_empty(),
        "once per attempt"
    );
}

#[test]
fn retry_from_test_without_restart_for_a_silent_step() {
    let (_s, d, t, _gate) = testing();
    let ask = |seen| mason_daemon::http::RetryAsk {
        to: Some("test".into()),
        seen: Some(seen),
        owner: true,
        ..Default::default()
    };
    let seen = mason_daemon::http::latest_run(&d.world().unwrap(), t);
    // Fresh: refused without --restart.
    assert!(
        mason_daemon::http::retry_task_at(&d, t.0, ask(seen), mason_daemon::daemon::now_ms())
            .is_err()
    );
    // Silent past the limit: allowed.
    let now = after(&d, 1);
    assert!(mason_daemon::http::retry_task_at(&d, t.0, ask(seen), now).is_ok());
}
