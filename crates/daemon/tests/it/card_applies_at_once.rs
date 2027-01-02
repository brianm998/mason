// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 5057, decision 4803: a diagnosis card the screen passes applies its recommended option
//! when it is there, not after the owner-wait window, and the owner can still choose another.

#![cfg(unix)]

use crate::support::*;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::{diagcause, diagnose, owner_wait, Daemon};
use mason_store::DiagnosisRow;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

const FIX: &str = "Fix the missing marker";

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

/// A daemon whose test step is red, so a filed task fails. The project runs no diagnosis of its
/// own: each test records its cards. Triage escalates every card it reads.
fn world(second_stage: bool) -> (Scratch, Arc<Daemon>, tempfile::TempDir) {
    let gate = tempfile::tempdir().unwrap();
    let turn = json!([
        {"sh": "echo $(date +%s%N) >> a.txt && git add a.txt && git -c user.name=t -c user.email=t@t commit -qm round"},
        {"call": {"tool": "submit_change", "args": {"summary": "round", "head": "$HEAD"}}}
    ]);
    let escalate = json!([{"call": {"tool": "submit_triage", "args": {
        "verdict": "escalate", "reasoning": "needs the owner"}}}]);
    let s = Scratch::new(
        "false",
        json!({"steps": {
            "explore": vec![explore_turn(); 8],
            "develop": vec![turn; 12],
            "triage": vec![escalate; 8],
        }}),
    );
    s.write_project("scratch", "false", "auto_retry = false\ndiagnose = false\n");
    s.push_files(&[(".mason/mason.toml", &def(gate.path()))], "project setup");
    let d = s.start_with(move |c| c.second_stage = second_stage);
    (s, d, gate)
}

fn failed(d: &Arc<Daemon>, title: &str) -> TaskId {
    let t = file_task(d, title);
    wait_state(d, t, State::Failed, 600);
    t
}

fn file_action(body: &str) -> Value {
    json!({"action": "file_task", "project": "scratch", "title": FIX,
           "body": body, "evidence": "marker.txt is missing"})
}

/// A card whose recommended option is `first`; the others are to run it again and to cancel.
fn card(first: Vec<Value>) -> Value {
    json!({
        "summary": "the marker is missing on this machine",
        "cause": "environment",
        "evidence_lines": ["the marker is missing"],
        "options": [
            {"label": "File the fix and wait for it", "recommended": true, "actions": first},
            {"label": "Run it again", "recommended": false, "action": "retry"},
            {"label": "Cancel the task", "recommended": false, "action": "cancel"}],
    })
}

fn fix_and_wait() -> Value {
    card(vec![
        file_action("The marker is missing."),
        json!({"action": "wait_for"}),
    ])
}

fn cause(mut a: Value) -> Value {
    a["kind"] = json!("cause");
    a["cause_key"] = json!("environment:marker");
    a
}

fn rows(d: &Daemon) -> Vec<DiagnosisRow> {
    d.store.diagnoses(None).unwrap()
}

fn row(d: &Daemon, id: u64) -> DiagnosisRow {
    rows(d).into_iter().find(|r| r.id == id).expect("the row")
}

fn args(r: &DiagnosisRow) -> Value {
    serde_json::from_str(&r.args).unwrap()
}

fn fixes(d: &Daemon) -> Vec<Task> {
    let w = d.world().unwrap();
    w.tasks
        .values()
        .filter(|t| t.title == FIX)
        .cloned()
        .collect()
}

fn applied(d: &Arc<Daemon>, id: u64) {
    wait_for("the pipeline to apply the card", 180, || {
        owner_wait::at_once_pass(d);
        let a = args(&row(d, id));
        // Refused once is refused for good: say why instead of waiting it out.
        assert!(a["at_once"].is_null(), "{}", a["at_once"]);
        a["applied_by"] == "pipeline"
    });
}

fn waits_of(d: &Daemon, t: TaskId) -> Option<u64> {
    let all = d.store.diagnosis_waits().unwrap();
    all.iter().find(|w| w.0 == t.0).map(|w| w.1)
}

#[test]
fn a_low_risk_cause_card_applies_its_recommendation_when_it_is_created() {
    let (_s, d, _gate) = world(false);
    let t = failed(&d, "Needs the marker");
    let id = diagcause::record_cause(&d, t, cause(fix_and_wait())).expect("a row");
    // No window passes: the daemon's own loop or this pass takes it.
    applied(&d, id);
    assert_eq!(row(&d, id).status, "applied");
    let filed = fixes(&d);
    assert_eq!(filed.len(), 1, "{}", args(&row(&d, id)));
    assert_eq!(waits_of(&d, t), Some(filed[0].id.0));
    let line = diagnose::alerts(&d)
        .into_iter()
        .find(|a| a.0 == format!("diagnosis-applied:{id}"))
        .map(|a| a.2)
        .expect("an applied line");
    assert!(
        line.contains("applied: File the fix and wait for it"),
        "{line}"
    );
    assert!(line.contains("2. Run it again"), "{line}");
    assert!(line.contains("3. Cancel the task"), "{line}");
}

#[test]
fn a_card_the_guard_refuses_still_waits_for_the_owner() {
    let (_s, d, _gate) = world(false);
    let t = failed(&d, "Touches a protected file");
    let a = card(vec![file_action(
        "Change the protected path crates/daemon/src/attention.rs.",
    )]);
    let id = diagcause::record_cause(&d, t, cause(a)).expect("a row");
    wait_for("triage to have had its turn", 180, || {
        !d.store.triage_of(t.0).unwrap().is_empty()
    });
    assert!(owner_wait::at_once_pass(&d).is_empty());
    assert_eq!(row(&d, id).status, "pending");
    assert!(fixes(&d).is_empty());
}

#[test]
fn the_owner_can_choose_another_option_after_the_pipeline_applied_one() {
    let (_s, d, _gate) = world(false);
    let t = failed(&d, "Needs the marker");
    diagnose::record_verdict(&d, t, fix_and_wait());
    let id = rows(&d).last().expect("a row").id;
    applied(&d, id);
    let filed = fixes(&d)[0].id;
    assert_eq!(waits_of(&d, t), Some(filed.0));
    let e = diagnose::choose(&d, &row(&d, id), 0).unwrap_err();
    assert!(e.contains("already applied"), "{e}");
    let said = diagnose::choose(&d, &row(&d, id), 1).expect("the retry");
    assert!(said.contains(&format!("canceled #{}", filed.0)), "{said}");
    assert!(said.contains("retried from"), "{said}");
    assert_eq!(task_of(&d, filed).state, State::Canceled);
    assert_eq!(waits_of(&d, t), None);
    assert_eq!(args(&row(&d, id))["applied_by"], "owner");
    // Once the owner has chosen, the card is answered.
    assert!(diagnose::choose(&d, &row(&d, id), 2).is_err());
}

/// A pending card of the project problem `key`.
fn problem(d: &Daemon, key: &str) -> u64 {
    let a = json!({
        "kind": "problem", "key": key, "project": "scratch",
        "summary": "the marker is missing",
        "evidence_lines": ["the marker is missing"],
        "options": [
            {"label": "File the fix", "recommended": true,
             "actions": [file_action("The marker is missing.")]},
            {"label": "Leave it", "recommended": false, "action": "dismiss"}],
    });
    let text = a.to_string();
    d.store
        .add_diagnosis_with_card(0, "file_task", &text, "pending", (now_ms(), 0), move |id| {
            diagnose::build_card(id, 0, &a).map(|c| c.to_string())
        })
        .unwrap()
}

#[test]
fn a_batch_problem_that_passes_the_screen_applies_and_a_release_problem_never_does() {
    let (_s, d, _gate) = world(false);
    let release = problem(&d, "release:scratch:1");
    let batch = problem(&d, "batch:scratch:1");
    // No batch is red in this world: the caller says both problems still stand.
    wait_for("the batch card to be applied", 60, || {
        owner_wait::at_once_pass_with(&d, &|_, _| true);
        row(&d, batch).status == "applied"
    });
    assert_eq!(args(&row(&d, batch))["applied_by"], "pipeline");
    assert_eq!(fixes(&d).len(), 1);
    assert_eq!(row(&d, release).status, "pending");
}

#[test]
fn second_stage_and_the_card_do_not_both_file_the_fix() {
    let (_s, d, _gate) = world(true);
    let t = failed(&d, "Red base");
    let mut a = cause(card(vec![
        file_action("The base is red."),
        json!({"action": "wait_for"}),
        json!({"action": "land_now", "reason": "the base is red"}),
    ]));
    a["cause"] = json!("base_red");
    let id = diagcause::record_cause(&d, t, a).expect("a row");
    assert_eq!(fixes(&d).len(), 1, "second stage filed the fix");
    wait_for("triage to have had its turn", 180, || {
        !d.store.triage_of(t.0).unwrap().is_empty()
    });
    assert!(owner_wait::at_once_pass(&d).is_empty());
    assert_eq!(row(&d, id).status, "pending", "land now stays the owner's");
    assert_eq!(fixes(&d).len(), 1);
}
