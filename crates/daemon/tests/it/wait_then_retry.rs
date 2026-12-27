// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2744: a diagnosis option `wait_for #B` then `retry` holds the retry until #B lands.

use crate::support::*;
use mason_core::*;
use mason_daemon::attention::Actor;
use mason_daemon::{diagcause, diagnose, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;

fn world() -> (Scratch, Arc<Daemon>) {
    world_with("")
}

fn world_with(extra: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start();
    // Nothing runs by itself: the test drives the state.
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

fn fail(d: &Arc<Daemon>, t: TaskId) {
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: t,
        reason: "r".into(),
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

fn option(blocker: TaskId) -> Value {
    json!({"diagnosis": 7, "actions": [
        {"action": "wait_for", "task": blocker.0},
        {"action": "retry", "step": "explore", "note": "the blocker has now landed"}
    ]})
}

#[test]
fn the_retry_waits_until_the_blocker_lands_and_keeps_its_note() {
    let (_s, d) = world();
    let b = file(&d, "blocker");
    let a = file(&d, "waiter");
    fail(&d, a);
    let out = diagnose::apply_args_by(&d, a.0, "compound", &option(b), Some(Actor::Owner))
        .expect("the option applies");
    assert!(
        out.contains("then retries from explore with the note"),
        "{out}"
    );
    let waits = d.store.diagnosis_waits().unwrap();
    assert_eq!(waits.len(), 1, "{waits:?}");
    let then: Value = serde_json::from_str(waits[0].2.as_deref().unwrap()).unwrap();
    assert_eq!(then["step"], "explore");
    // The wait passes while the blocker is open: the task stays failed, with no retry.
    for _ in 0..3 {
        diagcause::pass_waits(&d);
    }
    assert_eq!(state(&d, a), State::Failed);
    assert_eq!(retries(&d, a), 0);
    assert_eq!(d.store.diagnosis_waits().unwrap().len(), 1);
    // The blocker lands: the retry runs from explore with the option's note.
    d.emit(EventKind::ClosedNoChange {
        task: b,
        reason: "done".into(),
    })
    .unwrap();
    diagcause::pass_waits(&d);
    assert_eq!(retries(&d, a), 1);
    assert_ne!(state(&d, a), State::Failed);
    assert!(d.store.diagnosis_waits().unwrap().is_empty());
    let note = std::fs::read_to_string(d.task_dir(a).join("retry-note.txt")).unwrap_or_default();
    assert_eq!(note, "the blocker has now landed");
}

#[test]
fn a_canceled_blocker_ends_the_wait_without_the_retry() {
    // Recovery is on, with no retry from develop left that a session without a verdict could make.
    let (_s, d) = world_with("diagnose = true");
    let b = file(&d, "blocker");
    let a = file(&d, "waiter");
    spend_ladder(&d, a);
    fail(&d, a);
    diagnose::apply_args_by(&d, a.0, "compound", &option(b), Some(Actor::Owner)).unwrap();
    d.emit(EventKind::Canceled {
        task: b,
        delete_branch: false,
    })
    .unwrap();
    diagcause::pass_waits(&d);
    assert!(d.store.diagnosis_waits().unwrap().is_empty());
    assert_eq!(retries(&d, a), 0);
    assert!(
        !d.store.recoveries(Some(a.0)).unwrap().is_empty(),
        "recovery was not asked"
    );
}

#[test]
fn a_wait_without_a_stored_action_still_retries_plainly() {
    let (_s, d) = world();
    let b = file(&d, "blocker");
    let a = file(&d, "waiter");
    fail(&d, a);
    diagcause::wait_for(&d, a.0, &json!({"task": b.0})).unwrap();
    d.emit(EventKind::ClosedNoChange {
        task: b,
        reason: "done".into(),
    })
    .unwrap();
    diagcause::pass_waits(&d);
    assert_eq!(retries(&d, a), 1);
}
