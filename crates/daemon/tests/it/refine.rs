// SPDX-License-Identifier: GPL-3.0-or-later

//! #1749: refine reads a proposed issue-task and says what it needs. A real daemon; the fake
//! agent returns each verdict in turn. The quiet period is driven by the clock the tests pass
//! to `due`, never by waiting.

use crate::support::*;
use mason_adapter_api::service::Item;
use mason_core::*;
use mason_daemon::config::{RefineMode, TrackerCfg};
use mason_daemon::refine;
use mason_daemon::tracker::sync_items;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn tracker_section() -> String {
    "[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nimport_as = \"proposed\"\n".into()
}

fn cfg(max: u32) -> TrackerCfg {
    TrackerCfg {
        refine: RefineMode::Auto,
        refine_max: max,
        refine_quiet_s: 300,
        ..Default::default()
    }
}

fn issue(n: u64, body: &str) -> Item {
    Item {
        id: format!("I_{n}"),
        number: n,
        title: format!("Issue {n}"),
        body: body.into(),
        priority: "normal".into(),
        labels: vec!["mason".into()],
        author: "stranger".into(),
        open: true,
        created_ms: 1_000 + n,
        ..Default::default()
    }
}

fn needs_owner() -> Value {
    json!([{"call": {"tool": "submit_brief", "args": {
        "verdict": "needs_owner", "why": "no steps to reproduce",
        "questions_for_owner": ["Is advanced mode in scope?"],
        "questions_for_reporter": ["Which screen were you on?"]}}}])
}

fn ready(file: &str) -> Value {
    json!([{"call": {"tool": "submit_brief", "args": {
        "verdict": "ready", "summary": "write the greeting", "problem": "no greeting",
        "cause": "hello.txt:1", "change": "add hello.txt", "touches": [file],
        "exit_test": "hello.txt exists", "size": "small", "risk": "low", "priority": "normal"}}}])
}

fn split() -> Value {
    let part = |t: &str, f: &str, after: Value| {
        json!({"title": t, "after": after, "problem": "p", "cause": "a.rs:1", "change": "c",
            "touches": [f], "exit_test": "cargo test"})
    };
    json!([{"call": {"tool": "submit_brief", "args": {
        "verdict": "split", "summary": "two things", "why_split": "two separate problems",
        "touches": ["a.rs", "b.rs"],
        "parts": [part("first", "a.rs", json!([])), part("second", "b.rs", json!([0]))]}}}])
}

struct World {
    s: Scratch,
    d: Arc<Daemon>,
    pid: ProjectId,
    rec: tempfile::TempDir,
}

impl World {
    fn new(refines: Vec<Value>) -> World {
        let rec = tempfile::tempdir().unwrap();
        let develop = json!([
            {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {}/develop.txt", rec.path().display())},
            {"sh": TASK_SCRIPT_COMMIT},
            {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD",
                "criteria": [{"status": "met", "evidence": "hello.txt"}]}}}
        ]);
        let s = Scratch::new(
            "true",
            json!({"steps": {"refine": refines, "explore": [explore_turn()], "develop": [develop]}}),
        );
        s.write_project("scratch", "true", &tracker_section());
        let d = s.start();
        let pid = d.project_id_by_name("scratch").unwrap();
        World { s, d, pid, rec }
    }

    fn import(&self, n: u64, body: &str) -> TaskId {
        sync_items(&self.d, self.pid, "mason", &[issue(n, body)]);
        let row = self
            .d
            .store
            .tracker_items("scratch")
            .unwrap()
            .into_iter()
            .find(|r| r.number == n)
            .unwrap();
        TaskId(row.task)
    }

    fn task(&self, t: TaskId) -> Task {
        task_of(&self.d, t)
    }

    fn dir(&self, t: TaskId) -> std::path::PathBuf {
        self.d.task_dir(t)
    }

    fn note(&self, t: TaskId, text: &str) {
        let at = mason_daemon::daemon::now_ms();
        mason_daemon::ownernotes::append_as(
            &self.dir(t),
            at,
            mason_daemon::ownernotes::NOTE_STEP,
            text,
            "owner",
            "me",
        );
    }

    fn approve(&self, t: TaskId, body: Value) -> (u16, Value) {
        let who = self.d.cfg.owner_names[0].clone();
        call(
            &self.d,
            "POST",
            &who,
            &format!("/tasks/{}/approve", t.0),
            body,
        )
    }

    fn refine_alerts(&self) -> Vec<String> {
        mason_daemon::attention::alerts_now(&self.d)
            .into_iter()
            .filter(|(k, _, _)| k.contains("refine-"))
            .map(|(_, _, t)| t)
            .collect()
    }
}

fn call(d: &Arc<Daemon>, method: &str, who: &str, path: &str, body: Value) -> (u16, Value) {
    let (d, method, who, path) = (
        d.clone(),
        method.to_string(),
        who.to_string(),
        path.to_string(),
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method(method.as_str())
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", who)
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

#[test]
fn an_unclear_issue_ends_needs_owner_with_one_attention_item_and_both_question_sets() {
    let w = World::new(vec![needs_owner()]);
    let t = w.import(7, "Advanced mode issues");
    let now = mason_daemon::daemon::now_ms();
    assert_eq!(refine::due(&w.d, w.pid, &cfg(3), now), vec![t.0]);
    assert_eq!(refine::run_auto(&w.d, t, now).unwrap(), "needs_owner");
    assert_eq!(w.task(t).refine, Some(RefineMark::NeedsOwner));
    assert_eq!(w.task(t).state, State::Proposed);
    let notes = mason_daemon::ownernotes::list(&w.dir(t));
    let n = notes.iter().find(|n| n["kind"] == "refine").unwrap();
    assert_eq!(n["verdict"], "needs_owner");
    let text = n["note"].as_str().unwrap();
    assert!(text.contains("Is advanced mode in scope?") && text.contains("Which screen"));
    assert_eq!(w.refine_alerts().len(), 1);
    // Done once: nothing is due until something changes, and a refine note is no change.
    assert!(refine::due(&w.d, w.pid, &cfg(3), now + 10_000_000).is_empty());
    // The refine's own words never reach the owner section of a prompt.
    assert!(mason_daemon::ownernotes::block(&w.dir(t)).is_none());
}

#[test]
fn an_owner_note_reruns_refine_after_the_quiet_period_and_ready_clears_the_item() {
    let w = World::new(vec![needs_owner(), ready("src/greeting.rs")]);
    let t = w.import(7, "Advanced mode issues");
    let now = mason_daemon::daemon::now_ms();
    refine::run_auto(&w.d, t, now).unwrap();
    w.note(t, "advanced mode is the settings page");
    let at = refine::stamp(&w.dir(t));
    assert!(refine::due(&w.d, w.pid, &cfg(3), at + 299_000).is_empty());
    assert_eq!(refine::due(&w.d, w.pid, &cfg(3), at + 300_000), vec![t.0]);
    assert_eq!(refine::run_auto(&w.d, t, at + 300_000).unwrap(), "ready");
    assert_eq!(w.task(t).refine, Some(RefineMark::Refined));
    assert!(w.refine_alerts().is_empty());
    // The new brief is current; the old one stays in history.
    assert_eq!(refine::current(&w.dir(t)).unwrap()["verdict"], "ready");
    assert_eq!(refine::history(&w.dir(t)).len(), 2);
}

#[test]
fn the_loop_guard_stops_automatic_refines_and_the_count_is_stored() {
    let w = World::new(vec![needs_owner(), needs_owner(), needs_owner()]);
    let t = w.import(7, "vague");
    let mut now = mason_daemon::daemon::now_ms();
    for run in 1..=2u32 {
        assert_eq!(
            refine::due(&w.d, w.pid, &cfg(2), now),
            vec![t.0],
            "run {run}"
        );
        refine::run_auto(&w.d, t, now).unwrap();
        w.note(t, &format!("more {run}"));
        now = refine::stamp(&w.dir(t)) + 300_000;
    }
    // The count is in the store, not in memory.
    assert_eq!(w.d.store.intake_refine("scratch", 7).unwrap().0, 2);
    assert!(refine::due(&w.d, w.pid, &cfg(2), now).is_empty());
    let b = refine::current(&w.dir(t)).unwrap();
    assert!(b["brief"]["why"]
        .as_str()
        .unwrap()
        .contains("automatic refines used up"));
    // A manual run is not counted and not capped.
    refine::run_manual(&w.d, t, Some("try once more")).unwrap();
    assert_eq!(w.d.store.intake_refine("scratch", 7).unwrap().0, 2);
}

#[test]
fn five_edits_inside_the_quiet_period_give_one_automatic_refine() {
    let w = World::new(vec![needs_owner(), ready("src/greeting.rs")]);
    let t = w.import(7, "vague");
    refine::run_auto(&w.d, t, mason_daemon::daemon::now_ms()).unwrap();
    for i in 1..=5 {
        sync_items(
            &w.d,
            w.pid,
            "mason",
            &[issue(7, &format!("vague, edit {i}"))],
        );
    }
    let at = refine::stamp(&w.dir(t));
    assert!(refine::due(&w.d, w.pid, &cfg(3), at + 1_000).is_empty());
    assert_eq!(refine::due(&w.d, w.pid, &cfg(3), at + 300_000), vec![t.0]);
    refine::run_auto(&w.d, t, at + 300_000).unwrap();
    assert!(refine::due(&w.d, w.pid, &cfg(3), at + 900_000).is_empty());
    assert_eq!(w.d.store.intake_refine("scratch", 7).unwrap().0, 2);
}

#[test]
fn two_failed_sessions_in_a_row_end_in_needs_owner() {
    // Turns with no submission: the session fails.
    let w = World::new(vec![json!([]), json!([])]);
    let t = w.import(7, "vague");
    let now = mason_daemon::daemon::now_ms();
    assert!(refine::run_auto(&w.d, t, now).is_err());
    assert_eq!(w.task(t).refine, None);
    assert_eq!(refine::due(&w.d, w.pid, &cfg(3), now), vec![t.0]);
    assert!(refine::run_auto(&w.d, t, now).is_err());
    assert_eq!(w.task(t).refine, Some(RefineMark::NeedsOwner));
    let b = refine::current(&w.dir(t)).unwrap();
    assert!(b["brief"]["why"]
        .as_str()
        .unwrap()
        .starts_with("refine failed"));
    assert!(refine::due(&w.d, w.pid, &cfg(3), now + 10_000_000).is_empty());
}

#[test]
fn approving_a_ready_brief_skips_explore_and_the_brief_is_the_plan() {
    let w = World::new(vec![ready("src/greeting.rs")]);
    // The issue body names a different file than the brief.
    let t = w.import(7, "Please change `other/file.rs` somehow");
    refine::run_auto(&w.d, t, mason_daemon::daemon::now_ms()).unwrap();
    assert_eq!(w.task(t).refine, Some(RefineMark::Refined));
    let (code, v) = w.approve(t, json!({}));
    assert_eq!(code, 200, "{v}");
    let task = w.task(t);
    assert!(task.explored && task.approved);
    let plan = std::fs::read_to_string(w.dir(t).join("plan.json")).unwrap();
    assert_eq!(
        mason_daemon::file_hold::plan_files(&plan),
        vec!["src/greeting.rs".to_string()]
    );
    assert!(mason_adapter_api::contract::validate(
        "submit_plan",
        &serde_json::from_str(&plan).unwrap()
    )
    .is_ok());
    wait_state(&w.d, t, State::Landed, 600);
    assert!(
        !steps_run(&w.d, t).iter().any(|s| s == "explore"),
        "{:?}",
        steps_run(&w.d, t)
    );
    // The brief is outside the fence, the issue inside it.
    let prompt = std::fs::read_to_string(w.rec.path().join("develop.txt")).unwrap();
    let brief = prompt.find("Owner-approved brief").unwrap();
    let fence_end = prompt.find("=== end of TASK").unwrap();
    assert!(fence_end < brief);
    assert!(prompt.find("other/file.rs").unwrap() < fence_end);
    assert!(
        prompt[brief..].contains("hello.txt exists") && prompt[brief..].contains("src/greeting.rs")
    );
    let _ = &w.s;
}

#[test]
fn approve_with_explore_keeps_explore() {
    let w = World::new(vec![ready("src/greeting.rs")]);
    let t = w.import(7, "text");
    refine::run_auto(&w.d, t, mason_daemon::daemon::now_ms()).unwrap();
    let (code, v) = w.approve(t, json!({"explore": true}));
    assert_eq!(code, 200, "{v}");
    assert!(!w.task(t).explored);
    wait_state(&w.d, t, State::Landed, 600);
    assert_eq!(steps_run(&w.d, t)[0], "explore");
}

#[test]
fn a_stale_brief_is_refined_again_before_approval() {
    let w = World::new(vec![ready("src/greeting.rs"), ready("src/greeting.rs")]);
    let t = w.import(7, "text");
    refine::run_auto(&w.d, t, mason_daemon::daemon::now_ms()).unwrap();
    w.note(t, "actually, also handle the empty case");
    let (code, v) = w.approve(t, json!({}));
    assert_eq!(code, 409, "{v}");
    assert!(v.to_string().contains("out of date"), "{v}");
    assert_eq!(w.task(t).state, State::Proposed);
    // The refine it started finishes with a fresh brief, which approves.
    wait_for("the second brief", 120, || {
        refine::history(&w.dir(t)).len() == 2
    });
    wait_for("the marker", 60, || {
        w.task(t).refine == Some(RefineMark::Refined)
    });
    let (code, v) = w.approve(t, json!({}));
    assert_eq!(code, 200, "{v}");
    assert!(w.task(t).explored);
}

#[test]
fn a_split_brief_is_stored_and_approving_it_as_one_keeps_explore() {
    let w = World::new(vec![split()]);
    let t = w.import(7, "two things");
    assert_eq!(
        refine::run_auto(&w.d, t, mason_daemon::daemon::now_ms()).unwrap(),
        "split"
    );
    assert_eq!(w.task(t).refine, Some(RefineMark::SplitProposed));
    let b = refine::current(&w.dir(t)).unwrap();
    assert_eq!(b["brief"]["parts"].as_array().unwrap().len(), 2);
    let (code, _) = w.approve(t, json!({}));
    assert_eq!(code, 200);
    assert!(!w.task(t).explored);
    wait_state(&w.d, t, State::Landed, 600);
    assert_eq!(steps_run(&w.d, t)[0], "explore");
}

#[test]
fn off_and_queued_imports_are_not_refined() {
    let w = World::new(vec![needs_owner()]);
    let t = w.import(7, "text");
    let mut off = cfg(3);
    off.refine = RefineMode::Off;
    assert!(refine::due(&w.d, w.pid, &off, mason_daemon::daemon::now_ms()).is_empty());
    // A task that is no longer proposed (queued directly) is never due.
    w.d.emit(EventKind::Approved { task: t }).unwrap();
    assert!(refine::due(&w.d, w.pid, &cfg(3), mason_daemon::daemon::now_ms()).is_empty());
}
