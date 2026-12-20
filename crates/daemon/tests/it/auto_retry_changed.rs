// SPDX-License-Identifier: GPL-3.0-or-later

//! #2921: a base-red failure is never retried by itself and is released when the freeze lifts;
//! an automatic retry is made only when the task head, the base tip or the failure signature
//! changed since the last attempt.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use support::*;

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| {
        c.auto_retry_delays = vec![Duration::ZERO, Duration::ZERO, Duration::ZERO];
        c.auto_retry_tick = Duration::from_secs(3600);
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn failed(d: &Arc<Daemon>, reason: &str, cause: FailCause) -> TaskId {
    // A recovery session that ends with no verdict would send the task back to develop (decision
    // 2842), a retry of its own; spent, only the automatic retries under test are counted.
    let t = file_task_ladder_spent(d, "x");
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    fail_again(d, t, reason, cause);
    t
}

fn fail_again(d: &Arc<Daemon>, t: TaskId, reason: &str, cause: FailCause) {
    d.emit(EventKind::StepFailed {
        task: t,
        reason: reason.into(),
        class: Some(cause.class()),
        cause: Some(cause),
    })
    .unwrap();
}

fn retries(d: &Arc<Daemon>, t: TaskId) -> usize {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(
            |e| matches!(&e.event.kind, EventKind::Retried { task, auto: true, .. } if *task == t),
        )
        .count()
}

fn pass(d: &Arc<Daemon>) {
    mason_daemon::autoretry::pass(d);
}

fn move_base(d: &Arc<Daemon>, t: TaskId) {
    let w = d.world().unwrap();
    let p = d.project(w.tasks[&t].project).unwrap();
    let tree = mason_landing::git::run(&p.path, &["rev-parse", &format!("{}^{{tree}}", p.base)])
        .unwrap()
        .trim()
        .to_string();
    let parent = mason_landing::git::run(&p.path, &["rev-parse", &p.base])
        .unwrap()
        .trim()
        .to_string();
    let c = mason_landing::git::run(
        &p.path,
        &["commit-tree", &tree, "-p", &parent, "-m", "moved"],
    )
    .unwrap()
    .trim()
    .to_string();
    mason_landing::git::run(
        &p.path,
        &["update-ref", &format!("refs/heads/{}", p.base), &c],
    )
    .unwrap();
}

#[test]
fn a_base_red_failure_is_not_retried_while_frozen_and_is_released_when_it_lifts() {
    let (_s, d) = world();
    let t = failed(&d, "landing failed: batch #1: base red", FailCause::BaseRed);
    d.store.set_freeze("scratch", "red", None, 1).unwrap();
    pass(&d);
    assert_eq!(retries(&d, t), 0);
    d.store.clear_freeze("scratch").unwrap();
    pass(&d);
    assert_eq!(retries(&d, t), 1);
}

#[test]
fn a_second_identical_failure_on_the_same_head_and_base_is_not_retried() {
    let (_s, d) = world();
    let t = failed(&d, "something went sideways", FailCause::LandingService);
    pass(&d);
    assert_eq!(retries(&d, t), 1);
    fail_again(&d, t, "something went sideways", FailCause::LandingService);
    pass(&d);
    assert_eq!(retries(&d, t), 1, "nothing changed: no second retry");
    let task = task_of(&d, t);
    assert_eq!(
        mason_daemon::autoretry::status(&d, &task).map(|s| s.1),
        Some(None),
        "no retry is pending, so the failed alert shows"
    );
}

/// The retry starts the step that makes the task's branch at the base tip, which may happen
/// between two passes: that is not a change, whatever the speed of the machine.
#[test]
fn a_branch_the_retry_itself_made_at_the_base_is_not_a_change() {
    let (_s, d) = world();
    // Stop all dispatch, so no step the retry starts runs between the two passes.
    mason_daemon::attention::pause(&d, "", "all", "test", 3600).unwrap();
    let t = failed(&d, "something went sideways", FailCause::LandingService);
    pass(&d);
    assert_eq!(retries(&d, t), 1);
    let w = d.world().unwrap();
    let p = d.project(w.tasks[&t].project).unwrap();
    mason_landing::git::run(&p.path, &["branch", "-f", &p.branch(t.0), &p.base]).unwrap();
    let head = mason_landing::git::run(&p.path, &["rev-parse", &p.branch(t.0)]).unwrap();
    let base = mason_landing::git::run(&p.path, &["rev-parse", &p.base]).unwrap();
    assert_eq!(
        head.trim(),
        base.trim(),
        "the task branch head is not the base tip before the second pass"
    );
    fail_again(&d, t, "something went sideways", FailCause::LandingService);
    pass(&d);
    assert_eq!(retries(&d, t), 1, "the branch is at the base: nothing changed");
}

#[test]
fn a_failure_after_the_base_tip_moved_is_retried() {
    let (_s, d) = world();
    let t = failed(&d, "something went sideways", FailCause::LandingService);
    pass(&d);
    assert_eq!(retries(&d, t), 1);
    move_base(&d, t);
    fail_again(&d, t, "something went sideways", FailCause::LandingService);
    pass(&d);
    assert_eq!(retries(&d, t), 2);
}
