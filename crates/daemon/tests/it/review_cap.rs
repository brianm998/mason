// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 1381: a review that still asks for changes on its last allowed round does not fail the
//! task. With no blocking finding left the task goes on and the findings become proposals; with
//! one it waits on a card whose three answers each do what they say. A real daemon with the
//! fake agent. Nothing here asserts a duration.

use crate::support;
use mason_core::*;
use mason_daemon::{attention, reviewcap};
use mason_store::ProposalRow;
use serde_json::{json, Value};
use std::path::Path;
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
command = "true"
on_red = "develop"
max_rounds = 3
next = "review"

[step.review]
type = "agent"
category = "review"
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"
"#;

/// A line of every diff these tests make.
const REAL_LINE: &str = "diff --git a/a.txt b/a.txt";
const ALPHA: &str = "ALPHA widget overflows its buffer";
const BETA: &str = "BETA parser drops trailing newline";

fn develop(rec: &Path, n: u32) -> Value {
    json!([
        {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {}/dev{n}.txt", rec.display())},
        {"sh": format!("echo {n} >> a.txt && git add a.txt && git -c user.name=t -c user.email=t@t commit -qm round{n}")},
        {"call": {"tool": "submit_change", "args": {"summary": "round", "head": "$HEAD"}}}
    ])
}

fn finding(issue: &str, severity: &str) -> Value {
    json!({"issue": issue, "file": "a.txt", "severity": severity, "quote": REAL_LINE})
}

fn changes(findings: Value) -> Value {
    json!([{"call": {"tool": "submit_review",
        "args": {"verdict": "changes", "summary": "not yet", "findings": findings}}}])
}

fn approve_after_fix() -> Value {
    json!([{"call": {"tool": "submit_review", "args": {
        "verdict": "approve", "summary": "fine", "findings": [],
        "earlier": [{"round": 1, "index": 0, "status": "fixed", "note": "done"}]}}}])
}

fn start(steps: Value, extra: &str) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("false", json!({ "steps": steps }));
    s.write_project(
        "scratch",
        "false",
        &format!("auto_retry = false\ntest_reruns = 0\n{extra}"),
    );
    s.push_files(&[(".mason/mason.toml", DEF)], "project setup");
    let d = s.start();
    (s, d)
}

/// A task waiting on the card: one blocking finding and one minor one, validation off.
fn capped(rec: &Path) -> (Scratch, Arc<mason_daemon::Daemon>, TaskId) {
    let steps = json!({
        "develop": [develop(rec, 1), develop(rec, 2)],
        "review": [
            changes(json!([finding(ALPHA, "blocking"), finding(BETA, "minor")])),
            approve_after_fix()
        ],
    });
    let (s, d) = start(steps, "[review]\nvalidate = false\n");
    let t = file_task(&d, "Capped");
    wait_state(&d, t, State::NeedsAttention, 600);
    (s, d, t)
}

fn card_hash(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> String {
    attention::card_of(d, &task_of(d, t)).expect("a card").1
}

/// The owner picks option `n`, counted from 1.
fn answer(d: &Arc<mason_daemon::Daemon>, t: TaskId, n: &str) {
    let hash = card_hash(d, t);
    let owner = d.cfg.owner_names[0].clone();
    attention::answer(d, t, n, &hash, &owner).expect("answered");
}

fn proposals(d: &Arc<mason_daemon::Daemon>, from: TaskId) -> Vec<ProposalRow> {
    d.store
        .proposals()
        .unwrap()
        .into_iter()
        .filter(|p| p.filed_by == Some(from.0))
        .collect()
}

fn view(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> Value {
    reviewcap::view(d, &task_of(d, t))
}

/// The task as the API shows it.
fn shown(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> Value {
    let d = d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .uri(format!("/tasks/{}", t.0))
                .header("x-mason-as", "owner")
                .body(axum::body::Body::empty())
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        })
}

#[test]
fn with_no_blocking_finding_left_the_last_round_lands_and_files_each_as_a_proposal() {
    let rec = tempfile::tempdir().unwrap();
    let not = |i: u32| json!({"index": i, "verdict": "not_confirmed", "reason": "no such problem"});
    let (_s, d) = start(
        json!({
            "develop": [develop(rec.path(), 1)],
            "review": [changes(json!([finding(ALPHA, "blocking"), finding(BETA, "blocking")]))],
            "validate": [[{"call": {"tool": "submit_validation",
                "args": {"verdicts": [not(0), not(1)]}}}]],
        }),
        "",
    );
    let t = file_task(&d, "Minor only");
    wait_state(&d, t, State::Landed, 600);
    assert_eq!(task_of(&d, t).failures, 0);
    let filed = proposals(&d, t);
    let mut titles: Vec<&str> = filed.iter().map(|p| p.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(titles, vec![ALPHA, BETA]);
    assert!(filed.iter().all(|p| p.severity == "normal"), "{filed:?}");
    let v = shown(&d, t)["review_cap"].clone();
    for f in v["findings"].as_array().expect("findings") {
        assert_eq!(f["severity"], "minor", "{v}");
        assert_eq!(f["decision"], "proposed", "{v}");
        assert_eq!(f["addressed"], false, "{v}");
        assert!(f["proposal"].is_u64(), "{v}");
    }
    assert_eq!(v["packs"][0]["pack"], "built-in", "{v}");
    assert_eq!(v["packs"][0]["not_addressed"], 2, "{v}");
}

#[test]
fn a_blocking_finding_at_the_cap_waits_on_a_card_only_the_owner_answers() {
    let rec = tempfile::tempdir().unwrap();
    let (_s, d, t) = capped(rec.path());
    let task = task_of(&d, t);
    assert_eq!(task.failure, None);
    let (card, hash) = attention::card_of(&d, &task).expect("a card");
    assert_eq!(card.key, "review-cap");
    let labels: Vec<&str> = card.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(
        labels,
        vec![reviewcap::LAND, reviewcap::ROUND, reviewcap::CANCEL]
    );
    assert!(card.evidence.join("\n").contains(ALPHA), "{card:?}");

    let stranger = attention::answer(&d, t, "1", &hash, "a stranger").unwrap_err();
    assert_eq!(stranger.0, 403, "{stranger:?}");
    // Triage may recommend one more round (2) and nothing else (task 2096).
    for choice in ["1", "3", "Other: land it"] {
        let triage = attention::answer_as_triage(&d, t, choice, &hash).unwrap_err();
        assert_eq!(triage.0, 403, "{triage:?}");
    }
    assert_eq!(state_of(&d, t), State::NeedsAttention);
    assert!(proposals(&d, t).is_empty());
    assert_eq!(view(&d, t)["findings"][0]["decision"], "pending");
    let more = attention::answer_as_triage(&d, t, "2", &hash).expect("one more round");
    assert!(more.contains(reviewcap::ROUND), "{more}");
}

#[test]
fn land_lands_the_task_with_the_findings_as_follow_up_proposals() {
    let rec = tempfile::tempdir().unwrap();
    let (_s, d, t) = capped(rec.path());
    answer(&d, t, "1");
    wait_state(&d, t, State::Landed, 600);
    wait_for("the follow-up proposals", 60, || {
        proposals(&d, t).len() == 2
    });
    let filed = proposals(&d, t);
    assert!(filed.iter().any(|p| p.title == ALPHA), "{filed:?}");
    wait_for("the decision", 60, || {
        view(&d, t)["findings"][0]["decision"] == "land"
    });
    assert_eq!(view(&d, t)["findings"][0]["addressed"], false);
    // No second develop round.
    assert!(!rec.path().join("dev2.txt").exists());
}

#[test]
fn one_more_round_sends_the_findings_back_to_develop() {
    let rec = tempfile::tempdir().unwrap();
    let (_s, d, t) = capped(rec.path());
    answer(&d, t, "2");
    wait_state(&d, t, State::Landed, 600);
    let again = std::fs::read_to_string(rec.path().join("dev2.txt")).unwrap();
    assert!(again.contains(&format!("[blocking] {ALPHA}")), "{again}");
    let v = view(&d, t);
    assert_eq!(v["findings"][0]["decision"], "round", "{v}");
    assert_eq!(v["findings"][0]["addressed"], true, "{v}");
    assert_eq!(v["findings"][1]["addressed"], Value::Null, "{v}");
    assert!(proposals(&d, t).is_empty());
}

#[test]
fn cancel_cancels_the_task() {
    let rec = tempfile::tempdir().unwrap();
    let (_s, d, t) = capped(rec.path());
    answer(&d, t, "3");
    wait_state(&d, t, State::Canceled, 60);
    wait_for("the decision", 60, || {
        view(&d, t)["findings"][0]["decision"] == "cancel"
    });
    assert!(proposals(&d, t).is_empty());
}
