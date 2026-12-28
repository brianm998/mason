// SPDX-License-Identifier: GPL-3.0-or-later

//! #3316: a GitHub run polled once and then not for `POLL_STALE_MS` is not live. The sweep
//! cancels it and restarts the test step once, and the restart guard no longer refuses a restart
//! or a holder release for it. The clock is driven; nothing here waits for a duration.

use crate::support;
use mason_core::restart::Actor;
use mason_core::*;
use mason_daemon::remote_runs::POLL_STALE_MS;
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

/// A GitHub run of `t` that went out and was polled at `polled_at`.
fn go_out(d: &Arc<Daemon>, t: TaskId, id: &str, polled_at: u64) {
    let rec = d.cfg.hosts_dir().join(format!("{id}.remote"));
    mason_daemon::remote_runs::started(
        &d.cfg.hosts_dir(),
        id,
        &format!("task {}", t.0),
        "test_step",
        "u",
        "ubuntu-latest",
        1,
        &rec,
        3_600_000,
    );
    mason_daemon::remote_runs::polled(&rec, Some(polled_at), polled_at);
}

fn pass(d: &Arc<Daemon>, now: u64) -> Vec<u64> {
    let w = d.world().unwrap();
    mason_daemon::never_polled::pass(d, &w, now)
}

fn refusal(d: &Arc<Daemon>, t: TaskId, now: u64) -> Result<(), String> {
    let w = d.world().unwrap();
    let task = w.tasks.get(&t).unwrap().clone();
    mason_daemon::restartguard::check_at(d, &w, &task, Actor::Automated, now)
}

#[test]
fn a_stale_github_run_is_released_and_its_step_redispatched_once() {
    let (_s, d, t, _gate) = testing();
    let before = test_runs(&d, t);
    let t0 = mason_daemon::daemon::now_ms();
    go_out(&d, t, &format!("t{}r1-u", t.0), t0);
    // Polled lately: left alone.
    assert!(pass(&d, t0 + 1_000).is_empty());
    // Past the poll limit and the time after which a quiet step host counts as silent.
    let now = t0 + POLL_STALE_MS.max(d.cfg.health.limits.host_silent_ms) + 1_000;
    assert_eq!(pass(&d, now), vec![t.0]);
    wait_for("the step to run again", 60, || test_runs(&d, t) > before);
    let since = now.saturating_sub(d.cfg.auto_retry_window.as_millis() as u64);
    let said = d.store.auto_retry_reasons_since(t.0, since).unwrap();
    assert_eq!(
        said,
        vec![mason_daemon::never_polled::STALE_REASON.to_string()]
    );
    // A second stale run in the same window is left alone.
    go_out(&d, t, &format!("t{}r2-u", t.0), t0);
    assert!(pass(&d, now + 1).is_empty());
}

#[test]
fn release_holder_is_accepted_for_a_task_whose_only_run_is_stale() {
    let (_s, d, t, _gate) = testing();
    let t0 = mason_daemon::daemon::now_ms();
    go_out(&d, t, &format!("t{}r1-u", t.0), t0);
    let l = &d.cfg.health.limits;
    let fresh = t0 + 1_000;
    assert!(refusal(&d, t, fresh).is_err());
    let stale = t0 + POLL_STALE_MS.max(l.host_silent_ms) + 1_000;
    assert_eq!(refusal(&d, t, stale), Ok(()));
}
