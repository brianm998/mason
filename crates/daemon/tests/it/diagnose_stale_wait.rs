// SPDX-License-Identifier: GPL-3.0-or-later

//! s2741: a diagnosis card whose `wait_for` names a task that has landed, or is only proposed, is
//! made right instead of offering an option that is always refused. Landed: answering retries
//! the task and the stored card shows the rewritten label. Proposed: answering queues the blocker
//! and records the wait. Nothing here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::attention::{self, Actor};
use mason_daemon::diagnose;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use support::*;

fn def(gate: &Path) -> String {
    format!(
        r#"schema = 1
start = "explore"

[step.explore]
type = "agent"
category = "exploring"
next = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
command = "test -f {}/ok"
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"
"#,
        gate.display()
    )
}

fn turn() -> Value {
    json!([
        {"sh": "echo $(date +%s%N) >> a.txt && git add a.txt && git -c user.name=t -c user.email=t@t commit -qm round"},
        {"call": {"tool": "submit_change", "args": {"summary": "round", "head": "$HEAD"}}}
    ])
}

fn world() -> (Scratch, tempfile::TempDir, Arc<Daemon>) {
    let gate = tempfile::tempdir().unwrap();
    let steps = json!({"explore": vec![explore_turn(); 6], "develop": vec![turn(); 12]});
    let s = Scratch::new("false", json!({"steps": steps}));
    s.write_project("scratch", "false", "auto_retry = false\ndiagnose = false\n");
    s.push_files(&[(".mason/mason.toml", &def(gate.path()))], "project setup");
    let d = s.start();
    (s, gate, d)
}

/// A task that has failed, and a blocker held behind a proposed task: itself proposed or queued.
fn failed_and_blocker(d: &Arc<Daemon>, proposed: bool) -> (TaskId, TaskId) {
    let t = file_task(d, "Fails on the develop red");
    wait_state(d, t, State::Failed, 600);
    let hold = file_task_as(
        d,
        "Holds the blocker",
        "never lands",
        false,
        TrustSource::Owner,
        true,
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "The fix the card waits for".into(),
            body: "It fixes the red.".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed,
            blockers: vec![hold],
            not_before: None,
        })
        .unwrap();
    let b = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap();
    (t, b)
}

fn submission(b: TaskId) -> Value {
    json!({"summary": "the develop red is fixed by the other task", "options": [
        {"label": format!("Wait for #{}, then retry from test", b.0), "recommended": true,
         "actions": [{"action": "wait_for", "task": b.0},
                     {"action": "retry", "step": "test", "note": "retry once it landed"}]},
        {"label": "Cancel the task", "recommended": false, "action": "cancel"}]})
}

fn row_of(d: &Arc<Daemon>, t: TaskId) -> mason_store::DiagnosisRow {
    d.store
        .diagnoses(Some(t.0))
        .unwrap()
        .pop()
        .expect("a diagnosis")
}

fn answer_first(d: &Arc<Daemon>, t: TaskId) -> Result<(), String> {
    let _gate = diagnose::decide_gate();
    diagnose::answer_card(d, &row_of(d, t), Some(0), "", None, Actor::Owner)
}

#[test]
fn a_wait_for_a_task_that_landed_since_the_card_is_a_retry() {
    let (_s, _gate, d) = world();
    let (t, b) = failed_and_blocker(&d, false);
    diagnose::record_verdict(&d, t, submission(b));
    assert!(attention::card_of(&d, &task_of(&d, t)).is_some());
    assert_eq!(row_of(&d, t).status, "pending");
    d.emit(EventKind::ClosedNoChange {
        task: b,
        reason: "already_done: fixed".into(),
    })
    .unwrap();
    assert_eq!(task_of(&d, b).state, State::Landed);

    answer_first(&d, t).expect("the answer is carried out");
    let row = row_of(&d, t);
    assert_eq!(row.status, "applied");
    assert!(
        !row.args.contains("last_refusal"),
        "no refusal is stored: {}",
        row.args
    );
    assert!(
        !d.store
            .diagnosis_waits()
            .unwrap()
            .iter()
            .any(|w| w.0 == t.0),
        "no wait is recorded"
    );
    let retried = d
        .store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .any(|e| matches!(&e.event.kind, EventKind::Retried { task, .. } if *task == t));
    assert!(retried, "the task was retried");
    let card: Value = serde_json::from_str(&row.card).unwrap();
    let label = card["options"][0]["label"].as_str().unwrap();
    assert!(label.contains(&format!("#{} has landed", b.0)), "{label}");
    let action = card["options"][0]["action"].to_string();
    assert!(!action.contains("wait_for"), "{action}");
    if let Ok(out) = std::env::var("S2741_CARD_OUT") {
        std::fs::write(out, &row.card).unwrap();
    }
}

#[test]
fn a_wait_for_a_proposed_task_queues_it_when_the_owner_answers() {
    let (_s, _gate, d) = world();
    let (t, b) = failed_and_blocker(&d, true);
    assert_eq!(task_of(&d, b).state, State::Proposed);
    diagnose::record_verdict(&d, t, submission(b));
    // Never applied by itself: queuing a task is the owner's to choose.
    let row = row_of(&d, t);
    assert_eq!(row.status, "pending");
    let card: Value = serde_json::from_str(&row.card).unwrap();
    let label = card["options"][0]["label"].as_str().unwrap();
    assert!(
        label.starts_with(&format!("Queue #{} and wait for it", b.0)),
        "{label}"
    );

    answer_first(&d, t).expect("the answer is carried out");
    assert_ne!(task_of(&d, b).state, State::Proposed);
    assert!(
        d.store
            .diagnosis_waits()
            .unwrap()
            .iter()
            .any(|w| w.0 == t.0 && w.1 == b.0),
        "the wait is recorded"
    );
    assert!(!row_of(&d, t).args.contains("last_refusal"));
}
