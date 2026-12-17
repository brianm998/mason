// SPDX-License-Identifier: GPL-3.0-or-later

//! A repeated semantic finding on an unchanged task (#3050): the first goes back to develop, the
//! same set again for the same head ends the task for the owner, anything changed goes back.
//! Real git, the real coordinator, as in `semantic_overlap`.

use crate::support;
use mason_core::{EventKind, State};
use support::lw::*;
use support::*;

const BASE_STRUCT: &str = "pub struct Task {\n    pub id: u64,\n}\n";
const BASE_USE: &str = "fn make() -> Task {\n    Task {\n        id: 1,\n    }\n}\n";
const FIELD: &str = "pub struct Task {\n    pub id: u64,\n    pub approved_text: String,\n}\n";

fn world_with_task() -> (W, mason_core::TaskId) {
    let w = world(
        "window = \"3s\"\n",
        &[("src/task.rs", BASE_STRUCT), ("src/make.rs", BASE_USE)],
    );
    let t = w.task("adds a field", &[("src/task.rs", FIELD)]);
    (w, t)
}

fn send_backs(w: &W, t: mason_core::TaskId) -> usize {
    w.d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(|e| matches!(&e.event.kind, EventKind::SentBack { task, .. } if *task == t))
        .count()
}

/// The task submits again: back into the landing step.
fn readmit(w: &W, t: mason_core::TaskId) {
    w.d.emit(EventKind::StepSucceeded {
        task: t,
        next: Some(mason_core::Next {
            step: "land".into(),
            state: State::Landing,
        }),
    })
    .unwrap();
}

fn sent_file(w: &W, t: mason_core::TaskId) -> std::path::PathBuf {
    w.d.task_dir(t).join("semantic-sent.json")
}

#[test]
fn the_first_semantic_finding_goes_back_to_develop() {
    let (w, t) = world_with_task();
    wait_for("the task to go back", 120, || w.sent_back(t).is_some());
    assert!(w.sent_back(t).unwrap().contains("approved_text"));
    assert_ne!(state_of(&w.d, t), State::Failed);
    assert!(sent_file(&w, t).exists(), "the finding is recorded");
}

#[test]
fn a_repeated_semantic_finding_on_an_unchanged_task_fails_at_once() {
    let (w, t) = world_with_task();
    wait_for("the task to go back", 120, || w.sent_back(t).is_some());
    readmit(&w, t);
    wait_for("the task to fail", 120, || {
        state_of(&w.d, t) == State::Failed
    });
    assert_eq!(send_backs(&w, t), 1);
}

#[test]
fn a_changed_semantic_finding_goes_back_to_develop_again() {
    let (w, t) = world_with_task();
    wait_for("the task to go back", 120, || w.sent_back(t).is_some());
    // The last send-back said something else.
    let text = std::fs::read_to_string(sent_file(&w, t)).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["findings"] = serde_json::json!(["some other finding"]);
    std::fs::write(sent_file(&w, t), v.to_string()).unwrap();
    readmit(&w, t);
    wait_for("the second send-back", 120, || send_backs(&w, t) >= 2);
    assert_ne!(state_of(&w.d, t), State::Failed);
}

#[test]
fn the_same_finding_after_the_task_changed_goes_back_to_develop() {
    let (w, t) = world_with_task();
    wait_for("the task to go back", 120, || w.sent_back(t).is_some());
    // The last send-back was for another head.
    let text = std::fs::read_to_string(sent_file(&w, t)).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["head"] = serde_json::json!("0000000000000000000000000000000000000000");
    std::fs::write(sent_file(&w, t), v.to_string()).unwrap();
    readmit(&w, t);
    wait_for("the second send-back", 120, || send_backs(&w, t) >= 2);
    assert_ne!(state_of(&w.d, t), State::Failed);
}
