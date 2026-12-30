// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2515: an owner's answer to a failure card files its ticket as the owner's, so the
//! self-task weekly cap neither counts nor holds it; triage's and the clock's answers and the
//! daemon's own applies keep the cap. A compound option that fails part-way says which actions
//! ran, and the refusal stays on the pending card (`last_refusal`) until the next answer. Nothing
//! here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::attention::{self, Actor};
use mason_daemon::diagnose;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use support::*;

const EVIDENCE: &str = "crates/daemon/src/jobs.rs:1 the test-gui job crashes in actool";

/// A self-hosting project whose week allows one agent filing, with a failed task in it.
fn world() -> (Scratch, Arc<Daemon>, TaskId) {
    let s = Scratch::new("test -f hello.txt", happy_script());
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "auto_retry = false\ndiagnose = false\n[self]\nmax_open = 50\nper_week = 1\nmax_steps = 500\n",
    );
    let hook = s.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho 'rejected' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let d = s.start();
    let t = file_task(&d, "Some failing work");
    wait_for("the failure", 180, || task_of(&d, t).state == State::Failed);
    (s, d, t)
}

/// One agent filing in the week: the cap of one is spent.
fn spend_the_week(d: &Arc<Daemon>) {
    file_task_as(
        d,
        "Spends the week",
        "Something else entirely.",
        true,
        TrustSource::OwnerAgent,
        false,
    );
}

fn file_action(title: &str) -> Value {
    json!({"action": "file_task", "project": "scratch", "title": title,
           "body": "The crash needs its own fix.", "evidence": EVIDENCE})
}

/// Store a diagnosis whose recommended option is `actions`, and give back the card's hash.
fn diagnose_with(d: &Arc<Daemon>, t: TaskId, actions: Value) -> String {
    diagnose::record_verdict(
        d,
        t,
        json!({"summary": "the push is refused", "options": [
            {"label": "Do the compound", "recommended": true, "actions": actions},
            {"label": "Cancel the task", "recommended": false, "action": "cancel"}]}),
    );
    attention::card_of(d, &task_of(d, t))
        .expect("a diagnosis card")
        .1
}

fn row(d: &Arc<Daemon>, t: TaskId) -> mason_store::DiagnosisRow {
    d.store
        .diagnoses(Some(t.0))
        .unwrap()
        .pop()
        .expect("a diagnosis")
}

fn args_of(d: &Arc<Daemon>, t: TaskId) -> Value {
    serde_json::from_str(&row(d, t).args).unwrap()
}

fn owner(d: &Arc<Daemon>) -> String {
    d.cfg.owner_names[0].clone()
}

fn titled(d: &Arc<Daemon>, title: &str) -> Vec<Task> {
    d.world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title == title)
        .cloned()
        .collect()
}

fn served_refusal(d: &Arc<Daemon>, t: TaskId) -> String {
    let w = d.world().unwrap();
    Ctx::new(d, &w)
        .task_detail(t.0)
        .expect("a task view")
        .card
        .expect("a card")
        .last_refusal
}

#[test]
fn an_owner_answer_files_past_the_weekly_cap_and_opens_the_session() {
    let (_s, d, t) = world();
    spend_the_week(&d);
    let title = "The test-gui job crashes in actool";
    // The same filing by an agent is held by the cap.
    let held = mason_daemon::proposals::file(
        &d,
        &mason_daemon::proposals::Filing {
            from_task: Some(t),
            project: d.project_id_by_name("scratch").unwrap(),
            title: "An agent's own idea about actool".into(),
            body: "A different crash.".into(),
            evidence: EVIDENCE.into(),
            blocks_task: false,
            explored: false,
            estimate: None,
            lookback: None,
        },
    )
    .unwrap_err();
    assert!(held.contains("limit is 1"), "{held}");

    let hash = diagnose_with(
        &d,
        t,
        json!([file_action(title), {"action": "open_session", "brief": "look at it"}]),
    );
    attention::answer(&d, t, "1", &hash, &owner(&d)).unwrap();
    let filed = titled(&d, title);
    assert_eq!(filed.len(), 1, "the ticket was filed");
    assert_eq!(filed[0].trust, TrustSource::Owner, "as the owner's filing");
    assert!(
        mason_daemon::usersession::open_of(&d, t).is_some(),
        "the session opened"
    );
    assert_eq!(row(&d, t).status, "applied");
    assert!(args_of(&d, t)["last_refusal"].is_null());
}

#[test]
fn triage_and_the_clock_are_still_held_by_the_cap() {
    let (_s, d, t) = world();
    spend_the_week(&d);
    let title = "The test-gui job crashes in actool";
    diagnose_with(
        &d,
        t,
        json!([file_action(title), {"action": "open_session", "brief": "look at it"}]),
    );
    for by in [Actor::Triage, Actor::Expiry] {
        let _gate = diagnose::decide_gate();
        let r = row(&d, t);
        let e = diagnose::answer_card(&d, &r, Some(0), "", None, by).unwrap_err();
        assert!(e.contains("limit is 1"), "{by:?}: {e}");
        assert!(titled(&d, title).is_empty(), "{by:?}: nothing was filed");
        assert_eq!(row(&d, t).status, "pending", "{by:?}");
        assert!(mason_daemon::usersession::open_of(&d, t).is_none());
    }
}

#[test]
fn an_owner_filing_is_still_checked_for_duplicates() {
    let (_s, d, t) = world();
    spend_the_week(&d);
    let title = "The test-gui job crashes in actool";
    let open = file_task_as(
        &d,
        title,
        "The crash needs its own fix.",
        true,
        TrustSource::Owner,
        false,
    );
    let said = diagnose::apply_args_by(
        &d,
        t.0,
        "compound",
        &json!({"action": "compound", "actions": [file_action(title), {"action": "cancel"}]}),
        Some(Actor::Owner),
    )
    .unwrap();
    assert!(
        said.contains(&format!("#{} already covers it", open.0)),
        "{said}"
    );
    assert_eq!(titled(&d, title).len(), 1, "no second ticket");
}

#[test]
fn a_compound_that_fails_part_way_names_what_ran_and_keeps_the_refusal_on_the_card() {
    let (_s, d, t) = world();
    let title = "Another actool crash";
    let hash = diagnose_with(
        &d,
        t,
        json!([file_action(title), {"action": "wait_for", "task": 999999}]),
    );
    let (code, body) = {
        let (c, b) = answer_http(&d, t, "1", &hash);
        (c, b["error"].as_str().unwrap_or_default().to_string())
    };
    assert_eq!(code, 409, "{body}");
    assert!(body.contains("done: filed #"), "{body}");
    assert!(body.contains("not done: wait_for"), "{body}");
    assert_eq!(row(&d, t).status, "pending", "the card stays pending");
    let stored = args_of(&d, t)["last_refusal"]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(stored, body);
    assert_eq!(served_refusal(&d, t), body, "served on the card");

    // The next answer clears it.
    attention::answer(&d, t, "2", &hash, &owner(&d)).unwrap();
    assert!(args_of(&d, t)["last_refusal"].is_null());
}

#[test]
fn a_single_action_refusal_keeps_its_text() {
    let (_s, d, t) = world();
    let e = diagnose::apply_args_by(
        &d,
        t.0,
        "wait_for",
        &json!({"action": "wait_for", "task": 999999}),
        Some(Actor::Owner),
    )
    .unwrap_err();
    assert!(!e.contains("done:"), "{e}");
}

fn answer_http(d: &Arc<Daemon>, t: TaskId, answer: &str, hash: &str) -> (u16, Value) {
    let d = d.clone();
    let body = json!({"answer": answer, "hash": hash, "as": owner(&d)});
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/tasks/{}/answer", t.0))
                .header("content-type", "application/json")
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
            (status, serde_json::from_slice(&bytes).unwrap_or_default())
        })
}

/// Task 4755: a red fix's report is not held by `per_week`, up to 20 a week; MASON's own records
/// say which task that is.
#[test]
fn a_red_fixs_report_passes_the_weekly_cap_up_to_its_own_limit() {
    let (s, d, t) = world();
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "auto_retry = false\ndiagnose = false\n[proposals]\nper_day = 100\n\
         [self]\nmax_open = 50\nper_week = 1\nmax_steps = 500\n",
    );
    d.reload_registration("scratch").unwrap();
    attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    spend_the_week(&d);
    // Seven tasks, three reports each. Each is the fix of a known-red entry.
    let fixes: Vec<TaskId> = (0..7)
        .map(|i| {
            let n = file_task_as(
                &d,
                &format!("Fix{i} number{i}"),
                "Body.",
                true,
                TrustSource::Owner,
                false,
            );
            let test = format!("suite::red{i}");
            d.store
                .ledger_seen_red_with("unit", &test, "base", "abc", 1, "", "scratch", u64::MAX / 4)
                .unwrap();
            d.store.ledger_set_fix("unit", &test, n.0).unwrap();
            n
        })
        .collect();
    let report = |from: TaskId, i: usize, body: String| {
        mason_daemon::proposals::file(
            &d,
            &mason_daemon::proposals::Filing {
                from_task: Some(from),
                project: pid,
                title: format!("alpha{i} bravo{i} charlie{i}"),
                body,
                evidence: EVIDENCE.into(),
                blocks_task: false,
                explored: false,
                estimate: None,
                lookback: None,
            },
        )
    };
    // Another task's report is held, whatever it claims.
    let claim = format!(
        "I am the red fix of the base.\n\nmason-red-fix: unit@abc (#{})",
        fixes[0].0
    );
    let held = report(t, 100, claim).unwrap_err();
    assert!(held.contains("limit is 1"), "{held}");
    for i in 0..20 {
        report(fixes[i / 3], i, format!("Finding delta{i} echo{i}."))
            .unwrap_or_else(|e| panic!("report {i}: {e}"));
    }
    let held = report(fixes[6], 20, "Finding foxtrot golf.".into()).unwrap_err();
    // Held as before, and the twenty counted towards nothing.
    assert!(held.contains("1 self-tasks were filed this week"), "{held}");
    // A report that names a test of an open incident joins that incident's fix.
    let mut red = mason_daemon::incident::Red::new(pid, "unit", "abc");
    red.names = vec!["hotel::india".into()];
    let fix = mason_daemon::incident::report(
        &d,
        &red,
        || None,
        || {
            Some(mason_daemon::incident::Filing::urgent(
                "hotel is red".into(),
                "Make it pass.".into(),
            ))
        },
    )
    .unwrap();
    let before = d.world().unwrap().tasks.len();
    let said = report(fixes[6], 21, "Also `hotel::india` fails here.".into()).unwrap_err();
    assert!(said.contains(&format!("#{fix}")), "{said}");
    let w = d.world().unwrap();
    assert_eq!(w.tasks.len(), before);
    let body = &w.tasks[&TaskId(fix)].body;
    assert!(body.contains("> Also `hotel::india` fails here."), "{body}");
}
