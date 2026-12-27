// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1713: a failed task whose recovery ends short gets one second-stage session, a red base
//! files its fix and waits for it by itself, a repair that asks leaves a card, and a refused write
//! becomes a card whose option the daemon can carry out. The fake agent scripts every session;
//! nothing here asserts a duration.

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

fn develop(name: &str) -> Value {
    json!([
        {"sh": format!("echo {name} >> a.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{name}'")},
        {"call": {"tool": "submit_change", "args": {"summary": name, "head": "$HEAD"}}}
    ])
}

fn fix_turn() -> Value {
    json!([
        {"sh": "echo ok > fixed.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm 'the fix'"},
        {"call": {"tool": "submit_change", "args": {"summary": "added fixed.txt", "head": "$HEAD"}}}
    ])
}

/// A turn that ends with no commit and no result (three of them: the turn and its two nudges).
fn idle() -> [Value; 3] {
    [
        json!([{"sh": "true"}]),
        json!([{"sh": "true"}]),
        json!([{"sh": "true"}]),
    ]
}

fn repair_card() -> Value {
    json!([{"call": {"tool": "submit_diagnosis", "args": {
        "summary": "fixed.txt is missing from the branch",
        "cause": "code_defect",
        "evidence_lines": ["fixed.txt is missing"],
        "quote": "Please do: Needs a file",
        "options": [
            {"label": "Cancel the task", "recommended": false, "action": "cancel"},
            {"label": "Add the missing file", "recommended": true,
             "action": "repair", "summary": "add fixed.txt", "to_step": "test"}]}}}])
}

/// A diagnosis whose recommended option waits for the owner, so no hand-off follows it.
fn cancel_card() -> Value {
    json!([{"call": {"tool": "submit_diagnosis", "args": {
        "summary": "the branch is wrong",
        "cause": "code_defect",
        "evidence_lines": ["the test is red"],
        "quote": "Please do: x",
        "options": [
            {"label": "Cancel the task", "recommended": true, "action": "cancel"},
            {"label": "Run it again", "recommended": false, "action": "retry"}]}}}])
}

fn start(steps: Value, second_stage: bool) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("true", json!({"steps": steps}));
    s.write_project("scratch", "true", "auto_retry = false\ndiagnose = true");
    s.push_files(&[(".mason/mason.toml", DEF)], "project setup");
    let d = s.start_with(move |c| c.second_stage = second_stage);
    (s, d)
}

fn rows(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> Vec<mason_store::RecoveryRow> {
    d.store.recoveries(Some(t.0)).unwrap()
}

fn count(d: &Arc<mason_daemon::Daemon>, t: TaskId, decision: &str) -> usize {
    rows(d, t).iter().filter(|r| r.decision == decision).count()
}

fn failed_task(d: &Arc<mason_daemon::Daemon>, title: &str) -> TaskId {
    // Only one session is scripted, so the next one ends with no verdict: the ladder (decision
    // 2842) would send the task back to develop; spent, it hands off as these tests expect.
    let t = file_task_ladder_spent(d, title);
    wait_state(d, t, State::Failed, 600);
    wait_for("the first session to end", 600, || {
        mason_daemon::diagnose::running(d, t.0).is_none()
            && !d.store.diagnoses(Some(t.0)).unwrap().is_empty()
    });
    t
}

#[test]
fn a_repair_without_a_commit_starts_one_second_stage() {
    let [i1, i2, i3] = idle();
    let (_s, d) = start(
        json!({"develop": [develop("one"), i1, i2, i3, fix_turn()], "diagnose": [repair_card()]}),
        true,
    );
    let t = file_task(&d, "Needs a file");
    wait_for("the second stage's repair", 900, || {
        count(&d, t, "repaired") >= 1
    });
    assert_eq!(count(&d, t, "second"), 1, "{:?}", rows(&d, t));
    let repaired = rows(&d, t)
        .into_iter()
        .find(|r| r.decision == "repaired")
        .unwrap();
    assert!(
        repaired.why.contains("repaired by the second stage"),
        "{repaired:?}"
    );
    wait_for("the task to move on", 300, || {
        task_of(&d, t).state != State::Failed
    });
    // The owner heard of no hand-off: the second stage got it moving.
    assert_eq!(count(&d, t, "handoff"), 0, "{:?}", rows(&d, t));
}

#[test]
fn a_second_failure_with_the_same_signature_starts_no_second_stage() {
    let (_s, d) = start(
        json!({"develop": [develop("one")], "diagnose": [cancel_card()]}),
        true,
    );
    let t = failed_task(&d, "Fails twice");
    let failure = task_of(&d, t).failure.unwrap();
    let sig = mason_daemon::health::signature(&failure);
    let failed_at = task_of(&d, t).state_entered_at.0;
    d.store
        .add_recovery(
            t.0,
            &format!("second:{sig}"),
            "second",
            "earlier",
            failed_at,
            1,
        )
        .unwrap();
    use mason_daemon::second_stage::{maybe_start, Start};
    let before = count(&d, t, "second");
    match maybe_start(&d, t, "again") {
        Start::Skipped(why) => assert!(why.contains("already ran"), "{why}"),
        other => panic!("expected a skip, got {other:?}"),
    }
    assert_eq!(count(&d, t, "second"), before, "no second row");
    // The hand-off says why there was no second stage.
    recovery::handoff(&d, t, "stopped", None);
    let last = rows(&d, t)
        .into_iter()
        .rev()
        .find(|r| r.decision == "handoff")
        .unwrap();
    assert!(last.why.contains("no second stage"), "{last:?}");
}

#[test]
fn with_the_switch_off_the_handoff_is_unchanged() {
    let (_s, d) = start(
        json!({"develop": [develop("one")], "diagnose": [cancel_card()]}),
        false,
    );
    let t = failed_task(&d, "Switch off");
    assert_eq!(
        mason_daemon::second_stage::maybe_start(&d, t, "x"),
        mason_daemon::second_stage::Start::Off
    );
    recovery::handoff(&d, t, "stopped", None);
    assert_eq!(count(&d, t, "second"), 0);
    let last = rows(&d, t)
        .into_iter()
        .rev()
        .find(|r| r.decision == "handoff")
        .unwrap();
    assert_eq!(last.why, "stopped", "{last:?}");
    assert_eq!(task_of(&d, t).state, State::Failed);
}

#[test]
fn a_repair_that_asks_leaves_a_card() {
    let ask = json!([{"call": {"tool": "ask", "args": {
        "ask": "Should the wrapper be changed to 8.7?",
        "why": "The edit to the wrapper file was refused and only the owner can allow it.",
        "options": [
            {"label": "Change it to 8.7", "recommended": true},
            {"label": "Leave the wrapper alone"}]}}}]);
    let (_s, d) = start(
        json!({"develop": [develop("one"), ask], "diagnose": [repair_card()]}),
        true,
    );
    let t = file_task_ladder_spent(&d, "Repair asks");
    wait_for("the card", 900, || count(&d, t, "card") >= 1);
    assert_eq!(count(&d, t, "handoff"), 0, "{:?}", rows(&d, t));
    let diag = d.store.diagnoses(Some(t.0)).unwrap();
    let pending = diag
        .iter()
        .find(|r| r.status == "pending")
        .expect("pending");
    let card: Value = serde_json::from_str(&pending.card).unwrap();
    assert!(
        card["ask"].as_str().is_some() && card["options"].as_array().unwrap().len() == 2,
        "{card}"
    );
    // Every option can be carried out: a retry with the owner's words.
    assert_eq!(card["options"][0]["action"]["action"], "retry", "{card}");
    let w = d.world().unwrap();
    let shown = recovery::view(&d, w.tasks.get(&t).unwrap()).unwrap();
    assert_eq!(shown["state"], "card", "{shown}");
    assert!(shown["owner_decision"].is_string(), "{shown}");
}

fn base_red_card(land: bool) -> Value {
    let mut actions = vec![
        json!({"action": "file_task", "project": "scratch", "title": "Fix the red base",
               "body": "The base is red: fixed.txt is missing.", "evidence": "fixed.txt is missing"}),
        json!({"action": "wait_for"}),
    ];
    if land {
        actions.push(json!({"action": "land_now", "reason": "the base is red"}));
    }
    json!({
        "summary": "the base branch is red the same way",
        "cause": "base_red",
        "kind": "cause",
        "cause_key": "base_red:test",
        "evidence_lines": ["test is red on the base"],
        "options": [
            {"label": "Fix the base, then retry", "recommended": true, "actions": actions},
            {"label": "Cancel the task", "recommended": false, "action": "cancel"}],
    })
}

#[test]
fn a_red_base_files_one_task_and_retries_after_it_lands() {
    let (_s, d) = start(
        json!({"develop": [develop("one")], "diagnose": [cancel_card()]}),
        true,
    );
    let t = failed_task(&d, "Red base");
    let before = d.world().unwrap().tasks.len();
    mason_daemon::diagcause::record_cause(&d, t, base_red_card(true));
    let w = d.world().unwrap();
    assert_eq!(w.tasks.len(), before + 1, "one fix task was filed");
    let filed = w
        .tasks
        .values()
        .find(|x| x.title.contains("Fix the red base"))
        .expect("the fix task")
        .id;
    drop(w);
    // The failed task waits for it, so the wait's own retry runs when it lands.
    let waits = d.store.diagnosis_waits().unwrap();
    assert!(
        waits.iter().any(|w| (w.0, w.1) == (t.0, filed.0)),
        "{waits:?}"
    );
    assert_eq!(
        task_of(&d, t).state,
        State::Failed,
        "no retry before it lands"
    );
    // Land now stays the owner's: a pending card offers it alone.
    let diag = d.store.diagnoses(Some(t.0)).unwrap();
    let card = diag
        .iter()
        .rev()
        .find(|r| r.status == "pending")
        .expect("a card");
    let c: Value = serde_json::from_str(&card.card).unwrap();
    assert_eq!(c["options"][0]["action"]["action"], "land_now", "{c}");
    // Reusing: a second record does not file again (the filing dedupes on its title).
    mason_daemon::diagcause::record_cause(&d, t, base_red_card(false));
    assert_eq!(
        d.world()
            .unwrap()
            .tasks
            .values()
            .filter(|x| x.title.contains("Fix the red base"))
            .count(),
        1
    );
}

#[test]
fn a_red_base_does_nothing_by_itself_with_the_switch_off() {
    let (_s, d) = start(
        json!({"develop": [develop("one")], "diagnose": [cancel_card()]}),
        false,
    );
    let t = failed_task(&d, "Red base off");
    let before = d.world().unwrap().tasks.len();
    mason_daemon::diagcause::record_cause(&d, t, base_red_card(false));
    assert_eq!(d.world().unwrap().tasks.len(), before);
    assert!(d.store.diagnosis_waits().unwrap().is_empty());
}

#[test]
fn a_denied_write_yields_a_card_whose_option_can_be_carried_out() {
    let (s, d) = start(
        json!({"develop": [develop("one")], "diagnose": [cancel_card()]}),
        true,
    );
    let t = failed_task(&d, "Denied write");
    let p = d
        .project(d.world().unwrap().tasks.get(&t).unwrap().project)
        .unwrap();
    let wt = p.worktree(&d.cfg, t.0);
    std::fs::write(wt.join("wrapper.properties"), "version=8.5\n").unwrap();
    sh(&wt, &["add", "wrapper.properties"]);
    sh(
        &wt,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "wrapper",
        ],
    );
    let failed_at = task_of(&d, t).state_entered_at.0;
    // A write the harness refused, with the absolute path the agent used.
    let denied = vec![json!({
        "tool": "Edit", "path": wt.join("wrapper.properties").display().to_string(),
        "old": "8.5", "new": "8.7", "detail": "Permission to use Edit has been denied"})];
    assert!(mason_daemon::second_stage::denial_card(
        &d, t, failed_at, &denied
    ));
    let row = d
        .store
        .diagnoses(Some(t.0))
        .unwrap()
        .into_iter()
        .rev()
        .find(|r| r.status == "pending")
        .unwrap();
    let card: Value = serde_json::from_str(&row.card).unwrap();
    let act = card["options"][0]["action"].clone();
    assert_eq!(act["action"], "apply_patch", "{card}");
    // A patch with a wrong hash is refused, and nothing is written.
    let mut bad = act.clone();
    bad["new"] = json!("8.9");
    let e = mason_daemon::diagnose::apply_args(&d, t.0, "apply_patch", &bad, false).unwrap_err();
    assert!(e.contains("hash"), "{e}");
    assert_eq!(
        std::fs::read_to_string(wt.join("wrapper.properties")).unwrap(),
        "version=8.5\n"
    );
    // The approved one applies exactly that edit and commits it.
    mason_daemon::diagnose::apply_args(&d, t.0, "apply_patch", &act, false).unwrap();
    assert_eq!(
        std::fs::read_to_string(wt.join("wrapper.properties")).unwrap(),
        "version=8.7\n"
    );
    let log = sh(&wt, &["log", "-1", "--format=%s"]);
    assert!(log.contains("wrapper.properties"), "{log}");
    drop(s);
}

#[test]
fn a_denied_write_that_cannot_be_carried_out_is_not_offered() {
    let (_s, d) = start(
        json!({"develop": [develop("one")], "diagnose": [cancel_card()]}),
        true,
    );
    let t = failed_task(&d, "Denied outside");
    let failed_at = task_of(&d, t).state_entered_at.0;
    let denied = vec![
        json!({"tool": "Write", "path": "/etc/hosts", "old": null, "new": "x", "detail": "denied"}),
        json!({"tool": "Edit", "path": "a.txt", "old": "no such text", "new": "y", "detail": "denied"}),
    ];
    assert!(!mason_daemon::second_stage::denial_card(
        &d, t, failed_at, &denied
    ));
}

#[test]
fn the_view_lists_what_ran_and_the_one_open_decision() {
    let (_s, d) = start(
        json!({"develop": [develop("one")], "diagnose": [cancel_card()]}),
        true,
    );
    let t = failed_task(&d, "View");
    let failed_at = task_of(&d, t).state_entered_at.0;
    d.store
        .add_recovery(t.0, "second:x", "second", "a second stage", failed_at, 5)
        .unwrap();
    let w = d.world().unwrap();
    let v = recovery::view(&d, w.tasks.get(&t).unwrap()).unwrap();
    drop(w);
    let ran = v["ran"].as_array().unwrap();
    assert!(ran.iter().any(|r| r["decision"] == "second"), "{v}");
    assert_eq!(
        ran.last().unwrap()["decision"],
        "second",
        "in the order they ran: {v}"
    );
    assert_eq!(v["state"], "running", "{v}");
    assert!(
        v["owner_decision"].is_null(),
        "nothing waits for the owner: {v}"
    );
    d.store
        .add_recovery(
            t.0,
            "handoff",
            "handoff",
            "the owner must pick a version",
            failed_at,
            6,
        )
        .unwrap();
    let w = d.world().unwrap();
    let v = recovery::view(&d, w.tasks.get(&t).unwrap()).unwrap();
    assert_eq!(v["owner_decision"], "the owner must pick a version", "{v}");
}
