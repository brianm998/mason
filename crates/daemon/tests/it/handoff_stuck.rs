// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Task 2097: the paths that left a task with nobody acting on it. A reviewer's question is a
//! failed step (never an open run), a failed task whose recovery could not start is tried again,
//! and each dead end of a diagnosis `wait_for` ends in recovery.

use crate::support::*;
use mason_core::*;
use mason_daemon::{blockers, diagcause, recovery, Daemon};
use serde_json::json;
use std::sync::Arc;

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "diagnose = true");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn file(d: &Arc<Daemon>, title: &str, proposed: bool) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed,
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

#[test]
fn a_reviewer_that_asks_fails_its_step_and_leaves_no_open_run() {
    let card = json!({
        "ask": "Should the token expire after one hour or one day?",
        "why": "The ticket does not say and the security notes are silent on it.",
        "options": [{"label": "One hour", "recommended": true}, {"label": "One day"}],
        "evidence": ["the ticket"],
        "key": "k"
    });
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {
            "explore": [explore_turn()],
            "develop": [develop_turn()],
            "review": [[{"call": {"tool": "ask", "args": card}}]],
        }}),
    );
    s.write_project("scratch", "test -f hello.txt", "auto_retry = false");
    let def = "schema = 1\nstart = \"develop\"\n\n[step.develop]\ntype = \"agent\"\ncategory = \"developing\"\nnext = \"review\"\n\n[step.review]\ntype = \"agent\"\ncategory = \"review\"\nnext = \"land\"\n\n[step.land]\ntype = \"landing\"\ncategory = \"landing\"\n";
    s.push_files(&[(".mason/mason.toml", def)], "project setup");
    let d = s.start();
    let t = file_task(&d, "Reviewer asks");
    wait_state(&d, t, State::Failed, 600);
    let w = d.world().unwrap();
    assert!(
        w.step_runs
            .values()
            .all(|r| r.task != t || r.outcome.is_some()),
        "a run is still open"
    );
    let why = w.tasks[&t].failure.clone().unwrap_or_default();
    assert!(why.contains("cannot ask"), "{why}");
}

#[test]
fn a_no_session_wait_stops_explaining_a_failure_after_the_cooldown() {
    let (_s, d) = world();
    let t = file(&d, "x", false);
    fail(&d, t);
    let failed_at = d.world().unwrap().tasks[&t].state_entered_at.0;
    // After the row the failure itself made, so it is the last word.
    let at = mason_daemon::daemon::now_ms() + 1000;
    d.store
        .add_recovery(
            t.0,
            "step_failed",
            "waiting",
            "no session started: the agent CLI is down",
            failed_at,
            at,
        )
        .unwrap();
    let row = d
        .store
        .recoveries(Some(t.0))
        .unwrap()
        .into_iter()
        .find(|r| r.at_ms == at)
        .unwrap();
    // Within the cooldown the row explains the failure; past it, it explains nothing.
    assert!(!recovery::stale_no_session(&row, at + 1));
    assert!(recovery::stale_no_session(
        &row,
        at + recovery::NO_SESSION_COOLDOWN_MS
    ));
    // The pass runs without error on such a task (other rows may already settle it).
    recovery::retry_no_session(&d, at + recovery::NO_SESSION_COOLDOWN_MS);
}

fn waiting_on(d: &Arc<Daemon>, blocker: TaskId) -> TaskId {
    let t = file(d, "waiter", false);
    fail(d, t);
    d.store
        .add_diagnosis_wait(t.0, blocker.0, 0, 1, None)
        .unwrap();
    t
}

fn waits(d: &Arc<Daemon>, t: TaskId) -> bool {
    d.store
        .diagnosis_waits()
        .unwrap()
        .iter()
        .any(|(task, _, _)| *task == t.0)
}

#[test]
fn a_wait_on_a_canceled_task_ends_and_recovery_looks_at_the_waiter() {
    let (_s, d) = world();
    let b = file(&d, "blocker", false);
    let t = waiting_on(&d, b);
    d.emit(EventKind::Canceled {
        task: b,
        delete_branch: false,
    })
    .unwrap();
    diagcause::pass_waits(&d);
    assert!(!waits(&d, t));
    assert!(
        !d.store.recoveries(Some(t.0)).unwrap().is_empty(),
        "recovery was not asked"
    );
}

#[test]
fn a_wait_on_a_deferred_task_ends_and_recovery_looks_at_the_waiter() {
    let (_s, d) = world();
    let b = file(&d, "blocker", true);
    let t = waiting_on(&d, b);
    d.emit(EventKind::Deferred { task: b }).unwrap();
    diagcause::pass_waits(&d);
    assert!(!waits(&d, t));
    assert!(!d.store.recoveries(Some(t.0)).unwrap().is_empty());
}

#[test]
fn wait_for_refuses_proposed_and_deferred_targets() {
    let (_s, d) = world();
    let t = file(&d, "waiter", false);
    fail(&d, t);
    let p = file(&d, "proposal", true);
    let e = diagcause::wait_for(&d, t.0, &json!({"task": p.0})).unwrap_err();
    assert!(e.contains("never end"), "{e}");
    d.emit(EventKind::Deferred { task: p }).unwrap();
    let e = diagcause::wait_for(&d, t.0, &json!({"task": p.0})).unwrap_err();
    assert!(e.contains("never end"), "{e}");
    assert!(!waits(&d, t));
}

#[test]
fn a_blocker_deferred_or_waiting_for_a_day_is_reported_dead() {
    let (_s, d) = world();
    let b = file(&d, "blocker", true);
    let t = file(&d, "dependent", false);
    d.emit(EventKind::BlockerAdded {
        task: t,
        blocker: b,
    })
    .unwrap();
    d.emit(EventKind::Deferred { task: b }).unwrap();
    let mut w = (*d.world().unwrap()).clone();
    assert!(blockers::dead_blockers(&w, &w.tasks[&t]).is_empty());
    w.now = Timestamp(w.now.0 + blockers::STUCK_BLOCKER_MS + 1);
    assert_eq!(
        blockers::dead_blockers(&w, &w.tasks[&t]),
        vec![(b, State::Deferred)]
    );
}
