// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3431: a task waiting on a known-red fix task that is cancelled is retried when the ledger no
//! longer holds its red tests, moves its wait to another open fix the ledger names, and goes to
//! recovery only when the tests are still red with no open fix. State is polled; nothing here
//! checks how long anything took.

use crate::support::*;
use mason_core::*;
use mason_daemon::{diagcause, Daemon};
use serde_json::json;
use std::sync::Arc;

fn world() -> (Scratch, Arc<Daemon>) {
    world_with("")
}

fn world_with(extra: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn file(d: &Arc<Daemon>, title: &str) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

fn fail_red(d: &Arc<Daemon>, t: TaskId) {
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: t,
        reason: "red\n\nfailing tests: hello".into(),
        class: None,
        cause: None,
    })
    .unwrap();
}

fn state(d: &Arc<Daemon>, t: TaskId) -> State {
    d.world().unwrap().tasks[&t].state
}

fn retries(d: &Arc<Daemon>, t: TaskId) -> usize {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(|e| matches!(&e.event.kind, EventKind::Retried { task, .. } if *task == t))
        .count()
}

fn cancel(d: &Arc<Daemon>, t: TaskId) {
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
}

fn hold(d: &Arc<Daemon>, fix: Option<TaskId>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    d.store
        .ledger_seen_red_with(
            "checks",
            "hello",
            "base",
            "abc",
            now,
            "boom",
            "scratch",
            now + 86_400_000,
        )
        .unwrap();
    if let Some(f) = fix {
        d.store.ledger_set_fix("checks", "hello", f.0).unwrap();
    }
}

fn wait(d: &Arc<Daemon>, task: TaskId, blocker: TaskId) {
    let then = json!({"action": "retry", "step": "explore"}).to_string();
    d.store
        .add_diagnosis_wait(task.0, blocker.0, 0, 1, Some(&then))
        .unwrap();
}

#[test]
fn a_repay_waiting_on_a_cancelled_fix_whose_tests_were_lifted_is_retried() {
    let (_s, d) = world();
    let fix = file(&d, "fix");
    let t = file(&d, "waiter");
    fail_red(&d, t);
    wait(&d, t, fix);
    cancel(&d, fix);
    // The ledger holds nothing: the tests went green at the base.
    diagcause::pass_waits(&d);
    assert_eq!(retries(&d, t), 1);
    assert_ne!(state(&d, t), State::Failed);
    assert!(d.store.diagnosis_waits().unwrap().is_empty());
}

#[test]
fn a_wait_on_a_cancelled_fix_moves_to_the_open_fix_the_ledger_now_names() {
    let (_s, d) = world();
    let fix = file(&d, "fix");
    let other = file(&d, "other fix");
    let t = file(&d, "waiter");
    fail_red(&d, t);
    wait(&d, t, fix);
    hold(&d, Some(other));
    cancel(&d, fix);
    diagcause::pass_waits(&d);
    let waits = d.store.diagnosis_waits().unwrap();
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert_eq!((waits[0].0, waits[0].1), (t.0, other.0));
    assert_eq!(retries(&d, t), 0);
    assert_eq!(state(&d, t), State::Failed);
}

#[test]
fn a_wait_on_a_cancelled_fix_with_the_test_still_red_and_no_fix_goes_to_recovery() {
    // Recovery is on, with no retry from develop left that a session without a verdict could make.
    let (_s, d) = world_with("diagnose = true");
    let fix = file(&d, "fix");
    let t = file(&d, "waiter");
    spend_ladder(&d, t);
    fail_red(&d, t);
    wait(&d, t, fix);
    hold(&d, None);
    cancel(&d, fix);
    diagcause::pass_waits(&d);
    assert!(d.store.diagnosis_waits().unwrap().is_empty());
    assert_eq!(retries(&d, t), 0);
    assert!(
        !d.store.recoveries(Some(t.0)).unwrap().is_empty(),
        "recovery was not asked"
    );
}
