// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2069: a recovery session that died with the daemon (a restart or a takeover) is started
//! again once, then handed off; a `session` row alone is not a final decision. The fake agent
//! scripts the session; nothing here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::recovery;
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
command = "test -f fixed.txt"
next = "land"

[step.land]
type = "landing"
category = "landing"
"#;

fn develop() -> Value {
    json!([
        {"sh": "echo one >> a.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm one"},
        {"call": {"tool": "submit_change", "args": {"summary": "one", "head": "$HEAD"}}}
    ])
}

fn cancel_card() -> Value {
    json!([{"call": {"tool": "submit_diagnosis", "args": {
        "summary": "the branch is wrong",
        "cause": "code_defect",
        "evidence_lines": ["the test is red"],
        "quote": "Please do: Lost session",
        "options": [
            {"label": "Cancel the task", "recommended": true, "action": "cancel"},
            {"label": "Run it again", "recommended": false, "action": "retry"}]}}}])
}

/// A failed task whose project has recovery sessions off, so no session has started: the tests
/// write the rows a killed session would have left, then turn sessions on.
fn failed() -> (Scratch, Arc<mason_daemon::Daemon>, TaskId, u64) {
    let s = Scratch::new(
        "true",
        json!({"steps": {"develop": [develop()], "diagnose": [cancel_card()]}}),
    );
    s.write_project("scratch", "true", "auto_retry = false\ndiagnose = false");
    s.push_files(&[(".mason/mason.toml", DEF)], "project setup");
    let d = s.start();
    let t = file_task(&d, "Lost session");
    wait_state(&d, t, State::Failed, 600);
    wait_for("the waiting row", 120, || {
        d.store
            .recoveries(Some(t.0))
            .unwrap()
            .iter()
            .any(|r| r.decision == "waiting")
    });
    let at = task_of(&d, t).state_entered_at.0;
    (s, d, t, at)
}

fn sessions_on(s: &Scratch, d: &Arc<mason_daemon::Daemon>) {
    s.write_project("scratch", "true", "auto_retry = false\ndiagnose = true");
    d.reload_registration("scratch").unwrap();
}

fn count(d: &Arc<mason_daemon::Daemon>, t: TaskId, decision: &str) -> usize {
    d.store
        .recoveries(Some(t.0))
        .unwrap()
        .iter()
        .filter(|r| r.decision == decision)
        .count()
}

#[test]
fn a_lost_session_is_recorded_and_started_again() {
    let (s, d, t, at) = failed();
    d.store
        .add_recovery(t.0, "step_failed", "session", "looks", at, 1)
        .unwrap();
    sessions_on(&s, &d);
    recovery::restart_lost(&d);
    assert_eq!(count(&d, t, "lost"), 1);
    assert_eq!(count(&d, t, "session"), 2, "a new session started");
    wait_for("the new session's diagnosis", 300, || {
        !d.store.diagnoses(Some(t.0)).unwrap().is_empty()
    });
    let w = d.world().unwrap();
    let shown = recovery::view(&d, w.tasks.get(&t).unwrap()).unwrap();
    assert!(
        shown["why"].as_str().unwrap().contains("lost to a restart"),
        "{shown}"
    );
}

#[test]
fn a_session_with_a_diagnosis_for_the_failure_is_not_lost() {
    let (s, d, t, at) = failed();
    d.store
        .add_recovery(t.0, "step_failed", "session", "looks", at, 1)
        .unwrap();
    d.store
        .add_diagnosis(t.0, "ask", "{}", "pending", 2, at)
        .unwrap();
    sessions_on(&s, &d);
    recovery::restart_lost(&d);
    assert_eq!(count(&d, t, "lost"), 0);
    assert_eq!(count(&d, t, "session"), 1);
    assert_eq!(d.store.diagnoses(Some(t.0)).unwrap().len(), 1);
}

#[test]
fn a_second_lost_session_hands_off_without_a_third_start() {
    let (s, d, t, at) = failed();
    for (decision, why) in [
        ("session", "looks"),
        ("lost", "again"),
        ("session", "looks"),
    ] {
        d.store
            .add_recovery(t.0, "step_failed", decision, why, at, 1)
            .unwrap();
    }
    sessions_on(&s, &d);
    recovery::restart_lost(&d);
    assert_eq!(count(&d, t, "lost"), 1, "no second restart");
    assert_eq!(count(&d, t, "session"), 1, "no third start");
    assert_eq!(count(&d, t, "handoff"), 1);
    assert!(d.store.diagnoses(Some(t.0)).unwrap().is_empty());
}

#[test]
fn a_diagnosis_of_an_earlier_failure_does_not_hide_a_lost_session() {
    let (_s, d, t, at) = failed();
    d.store
        .add_diagnosis(t.0, "ask", "{}", "pending", 2, at.saturating_sub(10))
        .unwrap();
    d.store
        .add_recovery(t.0, "step_failed", "session", "looks", at, 1)
        .unwrap();
    // The waiting row of the first pass explains nothing about a lost session either.
    let facts = mason_daemon::health::gather(&d, now_ms_for_test());
    let f = facts.failed.iter().find(|f| f.task == t.0).unwrap();
    assert!(f.undiagnosed, "{f:?}");
}

fn now_ms_for_test() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}
