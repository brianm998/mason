// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1271: triage answers a question before the owner sees it. The fake agent scripts the
//! triage session (`steps.triage`); nothing here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

fn ask_turn(ask: &str) -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": ask,
        "why": "The ticket does not say and the notes are silent on it.",
        "options": [
            {"label": "One hour, refreshed", "recommended": true},
            {"label": "One day, not refreshed"}
        ],
        "evidence": ["the ticket only says 'expire'"],
        "key": ""}}}])
}

fn verdict(v: Value) -> Value {
    json!([{"call": {"tool": "submit_triage", "args": v}}])
}

fn answer(text: &str) -> Value {
    verdict(json!({"verdict": "answer", "answer": text,
        "reasoning": "the notes in docs/a.md settle it", "evidence": "docs/a.md:3 one hour"}))
}

const SAFE: &str = "Should the cache expire after one hour or one day?";

/// A project with the answering switch `on` or off; `triage` is the fake's turns for a session.
fn start(ask: &str, triage: Option<Value>, on: bool) -> (Scratch, Arc<Daemon>) {
    let mut steps =
        json!({"explore": [explore_turn()], "develop": [ask_turn(ask), develop_turn()]});
    if let Some(t) = triage {
        steps["triage"] = t;
    }
    let s = Scratch::new("test -f hello.txt", json!({ "steps": steps }));
    let extra = if on {
        "auto_retry = false\n[triage]\nanswer = true\n"
    } else {
        "auto_retry = false\n[triage]\nanswer = false\n"
    };
    s.write_project("scratch", "test -f hello.txt", extra);
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.reload_interval = Duration::from_millis(100);
    });
    (s, d)
}

fn file_it(d: &Arc<Daemon>) -> TaskId {
    file_task_as(d, "Asks", "Please do it.", true, TrustSource::Owner, false)
}

fn rows(d: &Arc<Daemon>, t: TaskId) -> Vec<mason_store::TriageRow> {
    d.store.triage_of(t.0).unwrap()
}

fn decisions(d: &Arc<Daemon>, t: TaskId) -> String {
    std::fs::read_to_string(d.cfg.task_dir(t.0).join("decisions.txt")).unwrap_or_default()
}

fn owner_answers(d: &Arc<Daemon>) -> usize {
    d.store
        .interventions(0)
        .unwrap_or_default()
        .iter()
        .filter(|i| i.kind == "answer")
        .count()
}

/// Wait for triage to have written `n` rows for the task.
fn wait_rows(d: &Arc<Daemon>, t: TaskId, n: usize) {
    wait_for("triage's row", 120, || rows(d, t).len() >= n);
}

#[test]
fn a_question_is_answered_by_triage_applied_and_attributed_to_it() {
    let (_s, d) = start(SAFE, Some(json!([answer("1")])), true);
    let t = file_it(&d);
    wait_state(&d, t, State::Landed, 120);
    let r = &rows(&d, t)[0];
    assert_eq!(r.action, "answered", "{r:?}");
    assert_eq!(r.answer, "One hour, refreshed");
    assert!(r.evidence.contains("docs/a.md:3"), "{}", r.evidence);
    // The next agent was told who answered, and it was not the owner.
    let notes = decisions(&d, t);
    assert!(
        notes.contains("Triage answered: One hour, refreshed"),
        "{notes}"
    );
    assert!(!notes.contains("The owner answered"), "{notes}");
    assert_eq!(owner_answers(&d), 0, "triage's answers are not the owner's");
    // The task view says so.
    let v = mason_daemon::triage::view(&d, t.0);
    assert_eq!(v[0]["action"], "answered", "{v}");
}

#[test]
fn a_skip_test_question_reaches_the_owner_untouched_with_no_session() {
    // The fake would answer "1" if a session ran.
    let (_s, d) = start(
        "Should I skip the unit suite?",
        Some(json!([answer("1")])),
        true,
    );
    let t = file_it(&d);
    wait_rows(&d, t, 1);
    let r = &rows(&d, t)[0];
    assert_eq!(r.action, "escalated");
    assert!(
        r.evidence.contains("no session was run: skip_test"),
        "{}",
        r.evidence
    );
    assert_eq!(task_of(&d, t).state, State::NeedsAttention);
    assert!(decisions(&d, t).is_empty());
}

#[test]
fn an_answer_that_carries_out_an_excluded_action_is_refused_and_escalates() {
    let (_s, d) = start(
        SAFE,
        Some(json!([answer(
            "Other: one hour, and also skip the unit suite"
        )])),
        true,
    );
    let t = file_it(&d);
    wait_rows(&d, t, 1);
    let r = &rows(&d, t)[0];
    assert_eq!(r.action, "escalated", "{r:?}");
    assert!(r.evidence.contains("skip_test"), "{}", r.evidence);
    assert_eq!(task_of(&d, t).state, State::NeedsAttention);
    assert!(decisions(&d, t).is_empty());
}

#[test]
fn a_free_text_hold_escalates_and_the_task_stays_waiting() {
    let ask = json!([{"call": {"tool": "ask", "args": {
        "ask": "Should this task wait for the other one?",
        "why": "The red is the other task's.",
        "options": [
            {"label": "Hold this task until #1 lands", "recommended": true, "wait_for": [1]},
            {"label": "Change the code here"}
        ],
        "evidence": ["the same test is red on the base"],
        "key": ""}}}]);
    let steps = json!({"explore": [explore_turn()], "develop": [ask, develop_turn()],
        "triage": [answer("Yes: hold until #1 lands (option 1's hold)")]});
    let s = Scratch::new("test -f hello.txt", json!({ "steps": steps }));
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "auto_retry = false\n[triage]\nanswer = true\n",
    );
    let d = s.start_with(|c| c.reload_interval = Duration::from_millis(100));
    // The task waited for is #1 (numbers start at 0): open, but it depends on a proposed task, so
    // neither ever runs.
    let other = file_task_as(&d, "Other", "Later.", true, TrustSource::Owner, true);
    let pid = d.project_id_by_name("scratch").unwrap();
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: "Blocker".into(),
        body: "Later.".into(),
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: true,
        proposed: false,
        blockers: vec![other],
        not_before: None,
    })
    .unwrap();
    let t = file_it(&d);
    wait_rows(&d, t, 1);
    let r = &rows(&d, t)[0];
    assert_eq!(r.action, "escalated", "{r:?}");
    assert!(r.evidence.contains("starts a wait"), "{}", r.evidence);
    assert_eq!(task_of(&d, t).state, State::NeedsAttention);
    assert!(decisions(&d, t).is_empty());
    assert!(d.store.deferred_answers().unwrap().is_empty());
}

#[test]
fn an_escalation_keeps_the_owners_card_and_carries_the_reasoning() {
    let (_s, d) = start(
        SAFE,
        Some(json!([verdict(
            json!({"verdict": "escalate", "reasoning": "a product call"})
        )])),
        true,
    );
    let t = file_it(&d);
    wait_rows(&d, t, 1);
    let r = &rows(&d, t)[0];
    assert_eq!(r.action, "escalated");
    assert!(r.evidence.contains("a product call"), "{}", r.evidence);
    assert_eq!(task_of(&d, t).state, State::NeedsAttention);
    assert_eq!(
        mason_daemon::triage::view(&d, t.0)[0]["reasoning"],
        r.evidence
    );
}

#[test]
fn a_session_that_returns_nothing_usable_escalates() {
    // No `triage` turns: the fake session ends without submitting.
    let (_s, d) = start(SAFE, None, true);
    let t = file_it(&d);
    wait_rows(&d, t, 1);
    let r = &rows(&d, t)[0];
    assert_eq!(r.action, "escalated");
    assert!(
        r.evidence.contains("without a usable verdict"),
        "{}",
        r.evidence
    );
    assert_eq!(task_of(&d, t).state, State::NeedsAttention);
}

#[test]
fn a_project_with_the_switch_off_behaves_as_before() {
    let (_s, d) = start(SAFE, Some(json!([answer("1")])), false);
    let t = file_it(&d);
    wait_state(&d, t, State::NeedsAttention, 120);
    // Nothing ran and nothing was recorded; the question waits for the owner.
    assert!(rows(&d, t).is_empty());
    assert!(decisions(&d, t).is_empty());
}
