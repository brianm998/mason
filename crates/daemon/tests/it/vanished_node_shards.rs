// SPDX-License-Identifier: GPL-3.0-or-later

//! A test step whose node shards ended without results is not kept live by its step host's poll
//! heartbeat (#3148). The clock is driven through the sweep's `now`; nothing waits for a duration.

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

fn late(d: &Arc<Daemon>) -> u64 {
    let l = &d.cfg.health.limits;
    mason_daemon::daemon::now_ms() + l.stuck_min_ms.max(l.host_silent_ms) + 60_000
}

/// Every poll of the step host answers, up to a second before `now`.
fn heartbeat_until(d: &Arc<Daemon>, t: TaskId, now: u64) {
    let w = d.world().unwrap();
    let run = w.open_run(t).unwrap();
    d.progress_report(run, |p, _| p.heartbeat(now - 1_000, 30_000));
}

fn live(d: &Arc<Daemon>, t: TaskId, now: u64) -> Option<String> {
    let w = d.world().unwrap();
    let task = w.tasks.get(&t).unwrap().clone();
    mason_daemon::restartguard::facts_at(d, &w, &task, now).live
}

fn silent(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let w = d.world().unwrap();
    mason_daemon::never_polled::silent_pass(d, &w, now)
}

#[test]
fn a_heartbeat_alone_does_not_keep_a_jobless_test_step_live() {
    let (_s, d, t, _gate) = testing();
    let now = late(&d);
    heartbeat_until(&d, t, now);
    assert_eq!(live(&d, t, now), None);
}

#[test]
fn the_silent_pass_restarts_a_reattached_step_with_no_job_behind_it() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    let now = late(&d);
    heartbeat_until(&d, t, now);
    let snapshot = d.world().unwrap();
    assert_eq!(silent(&d, now), vec![t.0]);
    wait_for("the step to run again", 60, || test_runs(&d, t) > before);
    // Once per attempt: the first attempt's snapshot gets nothing more.
    assert!(mason_daemon::never_polled::silent_pass(&d, &snapshot, now).is_empty());
}

#[test]
fn a_step_whose_node_shards_ended_without_results_is_placed_again() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    // The GitHub part was released uncollected and no node job is left: only a record that
    // finished remains, and the host's polls still answer.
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
    mason_daemon::remote_runs::finished(&d.cfg.hosts_dir(), &id, Some("released"));
    let now = late(&d);
    heartbeat_until(&d, t, now);
    assert_eq!(silent(&d, now), vec![t.0]);
    wait_for("the step to be placed again", 60, || {
        test_runs(&d, t) > before
    });
}

#[test]
fn a_step_waiting_for_a_runner_is_not_restarted() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    let _wait = mason_daemon::remote_runs::waiting(&d, t.0, "test_step", "u");
    let now = late(&d);
    heartbeat_until(&d, t, now);
    assert!(silent(&d, now).is_empty());
    assert_eq!(test_runs(&d, t), before);
}
