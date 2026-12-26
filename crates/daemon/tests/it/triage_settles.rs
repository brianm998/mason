// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2096: triage is on for a project with no `[triage]` table, a code failure's `retry` with
//! a hint is applied once per failure signature, and failure and cause cards go through triage
//! before the owner. The fake agent scripts the triage session (`steps.triage`). Nothing here
//! asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use support::*;

const END: &str = "=====END-OF-PROMPT=====";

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

fn turn(rec: &Path) -> Value {
    json!([
        {"sh": format!("printf '%s\\n{END}\\n' \"$FAKE_PROMPT\" >> {}/dev.txt", rec.display())},
        {"sh": "echo $(date +%s%N) >> a.txt && git add a.txt && git -c user.name=t -c user.email=t@t commit -qm round"},
        {"call": {"tool": "submit_change", "args": {"summary": "round", "head": "$HEAD"}}}
    ])
}

fn escalate() -> Value {
    json!([{"call": {"tool": "submit_triage", "args": {
        "verdict": "escalate", "reasoning": "needs the owner"}}}])
}

fn pick(n: &str) -> Value {
    json!([{"call": {"tool": "submit_triage", "args": {
        "verdict": "answer", "answer": n,
        "reasoning": "the card is plain", "evidence": "the failure text"}}}])
}

/// A world whose test step is red until `gate/ok` exists; the project has no `[triage]` table.
struct World {
    s: Scratch,
    rec: tempfile::TempDir,
    _gate: tempfile::TempDir,
}

fn world(triage: Vec<Value>) -> World {
    let rec = tempfile::tempdir().unwrap();
    let gate = tempfile::tempdir().unwrap();
    let steps = json!({
        "explore": vec![explore_turn(); 6],
        "develop": vec![turn(rec.path()); 12],
        "triage": triage,
    });
    let s = Scratch::new("false", json!({"steps": steps}));
    s.write_project("scratch", "false", "auto_retry = false\ndiagnose = false\n");
    s.push_files(&[(".mason/mason.toml", &def(gate.path()))], "project setup");
    World {
        s,
        rec,
        _gate: gate,
    }
}

impl World {
    /// The prompts written whole: what follows the last END line is one still being written.
    fn prompts(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.rec.path().join("dev.txt")).unwrap_or_default();
        let whole = text.rsplit_once(END).map_or("", |(whole, _)| whole);
        whole
            .split(END)
            .map(str::to_string)
            .filter(|p| !p.trim().is_empty())
            .collect()
    }
}

fn failed(d: &Arc<Daemon>, title: &str) -> TaskId {
    let t = file_task(d, title);
    wait_state(d, t, State::Failed, 600);
    t
}

fn retries(d: &Arc<Daemon>, t: TaskId) -> usize {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter(|e| matches!(&e.event.kind, EventKind::Retried { task, .. } if *task == t))
        .count()
}

fn rows(d: &Arc<Daemon>, t: TaskId) -> Vec<mason_store::TriageRow> {
    d.store.triage_of(t.0).unwrap()
}

/// A card whose recommended option is `cancel`, so nothing applies by itself.
fn cancel_first() -> Value {
    json!([
        {"label": "Cancel the task", "recommended": true, "action": "cancel"},
        {"label": "Retry with a hint", "recommended": false, "action": "retry",
         "step": "develop", "note": "HINT-TWO write the marker"}])
}

#[test]
fn a_project_with_no_triage_table_gets_triage_answers() {
    let ask = json!([{"call": {"tool": "ask", "args": {
        "ask": "Should the cache expire after one hour or one day?",
        "why": "The ticket does not say.",
        "options": [{"label": "One hour", "recommended": true}, {"label": "One day"}],
        "evidence": ["the ticket only says 'expire'"], "key": ""}}}]);
    let steps = json!({"explore": [explore_turn()], "develop": [ask, develop_turn()],
        "triage": [pick("1")]});
    let s = Scratch::new("test -f hello.txt", json!({ "steps": steps }));
    s.write_project("scratch", "test -f hello.txt", "auto_retry = false\n");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let t = file_task_as(&d, "Asks", "Please do it.", true, TrustSource::Owner, false);
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(rows(&d, t)[0].action, "answered");
}

#[test]
fn a_code_card_with_a_hint_is_retried_once_and_the_second_identical_failure_reaches_the_owner() {
    let w = world(vec![escalate(), escalate(), escalate()]);
    let d = w.s.start();
    let t = failed(&d, "Fails in code");
    let first = task_of(&d, t).state_entered_at.0;
    let retry = |hint: &str| {
        json!({"summary": "the marker file is missing", "cause": "code_defect",
        "options": [
            {"label": "Retry with the hint", "recommended": true, "action": "retry",
             "step": "develop", "note": hint},
            {"label": "Cancel the task", "recommended": false, "action": "cancel"}]})
    };
    mason_daemon::diagnose::record_verdict(&d, t, retry("HINT-ONE write the marker"));
    assert_eq!(retries(&d, t), 1, "applied by itself, no card");
    assert_eq!(d.store.diagnoses(Some(t.0)).unwrap()[0].status, "applied");
    wait_for("the second develop round", 600, || w.prompts().len() >= 2);
    assert!(w.prompts()[1].contains("HINT-ONE"), "the hint reached it");
    wait_for("the second failure", 600, || {
        let k = task_of(&d, t);
        k.state == State::Failed && k.state_entered_at.0 != first
    });
    mason_daemon::diagnose::record_verdict(&d, t, retry("HINT-ONE write the marker"));
    assert_eq!(retries(&d, t), 1, "the same signature is not retried again");
    let all = d.store.diagnoses(Some(t.0)).unwrap();
    assert_eq!(
        all.last().unwrap().status,
        "pending",
        "a card for the owner"
    );
    // Triage read it first and left it to the owner.
    wait_for("triage's row", 120, || !rows(&d, t).is_empty());
    assert_eq!(rows(&d, t)[0].action, "escalated");
    assert_eq!(task_of(&d, t).state, State::Failed);
}

#[test]
fn a_cause_card_is_triaged() {
    let w = world(vec![pick("2")]);
    let d = w.s.start();
    let t = failed(&d, "Cause card");
    let mut a = json!({"summary": "the marker file is missing", "cause": "code_defect",
        "options": cancel_first()});
    a["kind"] = json!("cause");
    a["cause_key"] = json!("sig:scratch:marker");
    a["project"] = json!("scratch");
    a["tasks"] = json!([t.0]);
    mason_daemon::diagcause::record_cause(&d, t, a);
    wait_for("triage's row", 120, || !rows(&d, t).is_empty());
    let r = &rows(&d, t)[0];
    assert_eq!(r.action, "answered", "{r:?}");
    assert_eq!(retries(&d, t), 1, "its pick was carried out");
}

#[test]
fn a_guard_refused_card_still_reaches_the_owner() {
    // Triage picks option 1, `cancel`, which it may never choose.
    let w = world(vec![pick("1")]);
    let d = w.s.start();
    let t = failed(&d, "Refused");
    let a = json!({"summary": "the marker file is missing", "cause": "code_defect",
        "options": cancel_first()});
    mason_daemon::diagnose::record_verdict(&d, t, a);
    wait_for("triage's row", 120, || !rows(&d, t).is_empty());
    let r = &rows(&d, t)[0];
    assert_eq!(r.action, "escalated", "{r:?}");
    assert_eq!(retries(&d, t), 0);
    assert_eq!(
        d.store.diagnoses(Some(t.0)).unwrap().last().unwrap().status,
        "pending"
    );
}
