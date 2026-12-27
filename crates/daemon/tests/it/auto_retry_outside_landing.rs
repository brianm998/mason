// SPDX-License-Identifier: GPL-3.0-or-later

//! s2278 (decision 2053): a first outside failure at landing (the stand-in here is a rejected
//! push; a CI job that never got a runner is classed the same way) starts no cause diagnosis, so
//! nothing holds the automatic retry and it relands the task with no owner action. The same
//! failure a second time with the same signature does start a diagnosis. The retry loop's tick is
//! set far away and the test calls one pass itself, so nothing waits on a clock.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;
use support::*;

fn hook(s: &Scratch, on: bool) {
    let p = s.origin.join("hooks/pre-receive");
    if on {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "#!/bin/sh\necho 'rejected by the hook' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    } else {
        let _ = std::fs::remove_file(&p);
    }
}

/// The agent's script: the task's steps, and a diagnose session that ends in a card (so a cause
/// diagnosis that starts leaves a row).
fn script() -> serde_json::Value {
    let mut script = happy_script();
    script["steps"]["diagnose"] = json!([json!([{"call": {"tool": "submit_diagnosis", "args": {
        "summary": "the push was refused by a hook",
        "cause": "environment",
        "quote": "Rejected twice",
        "evidence_lines": ["rejected by the hook"],
        "options": [{"label": "Retry", "recommended": true, "action": "retry"}]}}}])]);
    script
}

fn start(s: &Scratch) -> Arc<mason_daemon::Daemon> {
    s.start_with(|c| {
        c.auto_retry_delays = vec![Duration::ZERO, Duration::ZERO];
        c.auto_retry_tick = Duration::from_secs(3600);
    })
}

fn failed_outside(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> bool {
    let task = task_of(d, t);
    task.state == State::Failed && task.failure_class == Some(FailClass::Outside)
}

fn lands(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> usize {
    steps_run(d, t)
        .iter()
        .filter(|s| s.as_str() == "land")
        .count()
}

#[test]
fn a_first_outside_landing_failure_is_retried_with_no_diagnosis() {
    let s = Scratch::new("test -f hello.txt", script());
    s.write_project("scratch", "test -f hello.txt", "diagnose = true");
    hook(&s, true);
    let d = start(&s);
    let t = file_task(&d, "Never got a runner");
    wait_for("the outside failure", 180, || failed_outside(&d, t));
    assert!(!mason_daemon::diagcause::held(&d, t.0));
    hook(&s, false);
    mason_daemon::autoretry::pass(&d);
    wait_state(&d, t, State::Landed, 180);
    assert!(d.store.diagnoses(Some(t.0)).unwrap().is_empty());
}

#[test]
fn a_second_identical_outside_landing_failure_starts_a_diagnosis() {
    let s = Scratch::new("test -f hello.txt", script());
    s.write_project("scratch", "test -f hello.txt", "diagnose = true");
    hook(&s, true);
    let d = start(&s);
    let t = file_task(&d, "Rejected twice");
    wait_for("the first failure", 180, || failed_outside(&d, t));
    assert!(d.store.diagnoses(Some(t.0)).unwrap().is_empty());
    mason_daemon::autoretry::pass(&d);
    wait_for("the second failure", 180, || {
        failed_outside(&d, t) && lands(&d, t) >= 2
    });
    wait_for_reporting(
        "a diagnosis row",
        180,
        || !d.store.diagnoses(Some(t.0)).unwrap().is_empty(),
        || {
            format!(
                "{}\nretry reasons: {:?}",
                describe_task(&d, t),
                d.store.auto_retry_reasons_since(t.0, 0).unwrap_or_default()
            )
        },
    );
}
