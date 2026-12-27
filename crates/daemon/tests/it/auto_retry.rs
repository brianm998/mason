// SPDX-License-Identifier: GPL-3.0-or-later

//! s247: a failure outside the code is retried by the daemon itself, from the failed step; a
//! third one in the window stays failed; a failure about the code is never retried; three tasks
//! failing the same way are one alert. The retry loop's own tick is set far away and the tests
//! call one pass themselves, with zero delays, so nothing waits on a clock.

#![cfg(unix)]

use crate::support;
use mason_core::*;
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

fn start(s: &Scratch) -> Arc<mason_daemon::Daemon> {
    s.start_with(|c| {
        c.auto_retry_delays = vec![Duration::ZERO, Duration::ZERO];
        c.auto_retry_tick = Duration::from_secs(3600);
    })
}

fn auto_retries(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> usize {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(
            |e| matches!(&e.event.kind, EventKind::Retried { task, auto: true, .. } if *task == t),
        )
        .count()
}

/// A landing failure is diagnosed as a cause first (s1176) and its automatic retry waits for that
/// session to end; the fake agent ends it at once, with no verdict. The failure shows a moment
/// before the session is started, so look for the diagnosis row (`rows` in all, one per failure
/// so far) for a bounded while (a budget may spare a failure its session, so this is not an
/// assertion), then wait for the hold to go, before a pass.
fn settled(d: &Arc<mason_daemon::Daemon>, t: TaskId, rows: usize) {
    let end = std::time::Instant::now() + Duration::from_secs(90);
    while d.store.diagnoses(Some(t.0)).unwrap().len() < rows && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    wait_for("the cause diagnosis to end", 180, || {
        !mason_daemon::diagcause::held(d, t.0)
    });
}

/// The failure is the same each time, so the daemon retries only when something changed since
/// its last attempt (#2921): move the base one commit on, as a new base tip. The task's own branch
/// is left alone: landing sends a branch that moved after the self-guard approved it back to
/// development, which is not the outside failure this test is about.
fn new_base_tip(d: &Arc<mason_daemon::Daemon>, t: TaskId) {
    let w = d.world().unwrap();
    let p = d.project(w.tasks[&t].project).unwrap();
    let git = |args: &[&str]| {
        mason_landing::git::run(&p.path, args)
            .unwrap()
            .trim()
            .to_string()
    };
    let tree = git(&["rev-parse", &format!("{}^{{tree}}", p.base)]);
    let parent = git(&["rev-parse", &p.base]);
    let c = git(&["commit-tree", &tree, "-p", &parent, "-m", "the base moved"]);
    git(&["update-ref", &format!("refs/heads/{}", p.base), &c]);
}

fn failed_outside(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> bool {
    let task = task_of(d, t);
    task.state == State::Failed && task.failure_class == Some(FailClass::Outside)
}

#[test]
fn an_outside_failure_is_retried_twice_and_the_third_stays_failed() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    s.write_project("scratch", "test -f hello.txt", "diagnose = true");
    hook(&s, true);
    let d = start(&s);
    let t = file_task_ladder_spent(&d, "Push is rejected");
    wait_for("the first outside failure", 180, || failed_outside(&d, t));
    // First retry.
    settled(&d, t, 1);
    mason_daemon::autoretry::pass(&d);
    assert_eq!(auto_retries(&d, t), 1);
    new_base_tip(&d, t);
    wait_for_reporting(
        "the second outside failure",
        180,
        || {
            failed_outside(&d, t)
                && steps_run(&d, t)
                    .iter()
                    .filter(|s| s.as_str() == "land")
                    .count()
                    >= 2
        },
        || describe_task(&d, t),
    );
    // Second retry.
    settled(&d, t, 2);
    mason_daemon::autoretry::pass(&d);
    assert_eq!(auto_retries(&d, t), 2);
    new_base_tip(&d, t);
    wait_for_reporting(
        "the third outside failure",
        180,
        || {
            failed_outside(&d, t)
                && steps_run(&d, t)
                    .iter()
                    .filter(|s| s.as_str() == "land")
                    .count()
                    >= 3
        },
        || describe_task(&d, t),
    );
    // No retry is left in the window: it stays failed, and the usual alert is raised.
    settled(&d, t, 3);
    mason_daemon::autoretry::pass(&d);
    assert_eq!(auto_retries(&d, t), 2);
    assert_eq!(state_of(&d, t), State::Failed);
    let (done, next) = mason_daemon::autoretry::status(&d, &task_of(&d, t)).unwrap();
    assert_eq!((done, next), (2, None));
    assert!(mason_daemon::attention::alerts_now(&d)
        .iter()
        .any(|a| a.0 == format!("failed:{}", t.0)));
}

#[test]
fn an_outside_failure_that_clears_lands_after_one_automatic_retry() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    s.write_project("scratch", "test -f hello.txt", "diagnose = true");
    hook(&s, true);
    let d = start(&s);
    let t = file_task(&d, "Push is rejected once");
    wait_for("the outside failure", 180, || failed_outside(&d, t));
    // While a retry is coming, the failure is not an alert yet.
    assert!(!mason_daemon::attention::alerts_now(&d)
        .iter()
        .any(|a| a.0 == format!("failed:{}", t.0)));
    hook(&s, false);
    settled(&d, t, 1);
    mason_daemon::autoretry::pass(&d);
    wait_state(&d, t, State::Landed, 180);
    assert_eq!(auto_retries(&d, t), 1);
    assert_eq!(
        steps_run(&d, t)
            .iter()
            .filter(|s| s.as_str() == "develop")
            .count(),
        1,
        "the retry went to the failed step, not back to develop"
    );
}

#[test]
fn a_failure_about_the_code_is_never_retried() {
    // Tests that always fail: the task fails after its rounds, about the code.
    let s = Scratch::new("false", happy_script());
    s.write_project("scratch", "false", "diagnose = true");
    let d = start(&s);
    // Fallback retries from develop also emit Retried { auto: true }. Spend only
    // those retries so every such event would count against the policy under test.
    let t = file_task_ladder_spent(&d, "Red tests");
    wait_state(&d, t, State::Failed, 300);
    // The failure is visible before diagnosis starts. Wait for its handoff so
    // a diagnosis hold cannot be the reason the retry pass skips this task.
    wait_for("recovery to hand off the code failure", 180, || {
        d.store
            .recoveries(Some(t.0))
            .unwrap()
            .iter()
            .any(|r| r.decision == "handoff")
            && mason_daemon::diagnose::running(&d, t.0).is_none()
            && !mason_daemon::diagcause::held(&d, t.0)
    });
    assert_eq!(state_of(&d, t), State::Failed);
    assert_eq!(task_of(&d, t).failure_class, Some(FailClass::Code));
    assert_eq!(auto_retries(&d, t), 0);
    mason_daemon::autoretry::pass(&d);
    assert_eq!(auto_retries(&d, t), 0);
    assert_eq!(state_of(&d, t), State::Failed);
    assert_eq!(task_of(&d, t).failure_class, Some(FailClass::Code));
}

#[test]
fn three_tasks_failing_the_same_way_raise_one_alert() {
    let s = Scratch::new("test -f hello.txt", unique_script());
    s.write_project("scratch", "test -f hello.txt", "diagnose = true");
    hook(&s, true);
    let d = start(&s);
    let ts: Vec<TaskId> = (0..3)
        .map(|i| file_task(&d, &format!("Rejected {i}")))
        .collect();
    for t in &ts {
        wait_for("an outside failure", 300, || failed_outside(&d, *t));
    }
    let alerts: Vec<_> = mason_daemon::attention::alerts_now(&d)
        .into_iter()
        .filter(|a| a.0.starts_with("outside-burst:"))
        .collect();
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert!(
        alerts[0].2.starts_with("3 tasks failed outside the code"),
        "{}",
        alerts[0].2
    );
}
