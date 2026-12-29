// SPDX-License-Identifier: GPL-3.0-or-later

//! The CI setup chat (task 4596): an owner session about a project, with `file_task` in its
//! contract. The agent is scripted; nothing here waits for a time, only for the events the session
//! stores.

use crate::support;
use mason_core::TrustSource;
use mason_daemon::daemon::now_ms;
use mason_daemon::{ci_setup as cs, setup_session, usersession as us, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

fn world(extra: &str, script: Value) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {"ci-setup": [script]}}));
    s.write_project("scratch", "true", extra);
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

fn sid_of(v: &Value) -> u64 {
    v["session"]["id"].as_u64().unwrap()
}

fn wait_idle(d: &Arc<Daemon>, id: u64) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= 1)
    });
}

/// `POST path` as `who`: the status and the body.
fn post(d: &Arc<Daemon>, who: &str, path: &str) -> (u16, Value) {
    let (d, who, path) = (d.clone(), who.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("x-mason-as", who)
                .body(axum::body::Body::empty())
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

fn ids(d: &Arc<Daemon>, id: u64) -> Vec<u64> {
    d.store
        .owner_messages(id, 0)
        .unwrap()
        .iter()
        .map(|m| m.id)
        .collect()
}

#[test]
fn a_ci_setup_session_belongs_to_the_project_files_a_task_and_reopens_as_the_same_conversation() {
    let turn = json!([
        {"call": {"tool": "setup_progress", "args": {"step": "inventory", "state": "done"}}},
        {"call": {"tool": "file_task", "args": {"kind": "code", "title": "Connect CI to MASON",
            "body": "Add [watch.ci] to .mason/mason.toml."}}},
        {"say": "Filed one code task."}
    ]);
    let (_s, d) = world("", turn);
    let pid = d.project_id_by_name("scratch").unwrap();
    let started = cs::start(&d, "scratch", "brian").unwrap();
    let sid = sid_of(&started);
    assert_eq!(started["session"]["created"], true);
    let row = d.store.owner_session(sid).unwrap().unwrap();
    assert_eq!(row.kind, "ci-setup");
    assert_eq!((row.task, row.project), (None, Some(pid.0)));
    let again = cs::start(&d, "scratch", "brian").unwrap();
    assert_eq!(
        (sid_of(&again), again["session"]["created"].clone()),
        (sid, json!(false))
    );

    wait_idle(&d, sid);
    let w = d.world().unwrap();
    let titles: Vec<&str> = w.tasks.values().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, vec!["Connect CI to MASON"]);
    let items = setup_session::progress(
        &d,
        mason_adapter_api::contract::setup_steps(cs::SETUP.step),
        &d.store.owner_session(sid).unwrap().unwrap(),
    );
    assert_eq!(
        items,
        [
            ("inventory", "done"),
            ("decisions", "pending"),
            ("tasks_filed", "doing"),
            ("connected", "pending"),
            ("first_reading", "pending"),
        ]
        .map(|(a, b)| (a, b.to_string()))
    );
    assert!(d
        .store
        .owner_messages(sid, 0)
        .unwrap()
        .iter()
        .any(|m| m.text == "CI setup started for scratch"));

    // It ends by idle_end_h like any owner session, and open brings the same conversation back.
    let before = ids(&d, sid);
    let ended = us::end_idle(&d, now_ms() + 25 * 3_600_000);
    assert_eq!(ended, vec![sid]);
    let opened = cs::open(&d, "scratch", "brian").unwrap();
    assert_eq!(sid_of(&opened), sid);
    assert_eq!(d.store.owner_session(sid).unwrap().unwrap().state, "open");
    assert!(ids(&d, sid).starts_with(&before));
}

#[test]
fn a_filing_selfguard_refuses_makes_no_task() {
    let gate = tempfile::tempdir().unwrap();
    let gate_file = gate.path().join("go");
    let hold = json!([{"sh": crate::support::gate_loop(&gate_file, "0.05")}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"ci-setup": [[{"say": "ready"}]], "explore": [hold]}}),
    );
    s.write_project("scratch", "true", "[self]\nmax_open = 1\n");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    // One self-task is open, which is the whole allowance.
    file_task_as(
        &d,
        "A self task",
        "Hold.",
        false,
        TrustSource::OwnerAgent,
        false,
    );
    let sid = sid_of(&cs::start(&d, "scratch", "brian").unwrap());
    wait_idle(&d, sid);
    let before = d.world().unwrap().tasks.len();
    let code = json!({"kind": "code", "title": "Connect CI", "body": "Do it."});
    let e = cs::file_task(&d, sid, &code).unwrap_err();
    assert!(e.contains("self-tasks are open"), "{e}");
    assert_eq!(d.world().unwrap().tasks.len(), before);
    let said = d.store.owner_messages(sid, 0).unwrap();
    assert!(said.iter().any(|m| m.text.contains("filing refused")));
    std::fs::write(&gate_file, "").unwrap();
}

#[test]
fn only_the_owner_starts_one_and_only_for_a_known_project() {
    let (_s, d) = world("", json!([{"say": "ready"}]));
    assert_eq!(cs::start(&d, "nope", "brian").unwrap_err().0, 404);
    assert_eq!(cs::open(&d, "scratch", "brian").unwrap_err().0, 404);
    for action in ["start", "open"] {
        let path = format!("/projects/scratch/ci/setup/{action}");
        let (code, body) = post(&d, "mallory", &path);
        assert_eq!(code, 403, "{body}");
    }
    assert!(d.store.all_owner_sessions(None).unwrap().is_empty());
    let (code, body) = post(&d, "brian", "/projects/scratch/ci/setup/start");
    assert_eq!(code, 200, "{body}");
    wait_idle(&d, body["session"]["id"].as_u64().unwrap());
}

#[test]
fn the_seed_names_the_base_branchs_workflows_and_open_tasks() {
    let (s, d) = world("", json!([{"say": "ready"}]));
    s.push_files(
        &[(
            ".github/workflows/ci.yml",
            "name: Build and test\non:\n  push:\n    branches: [main]\njobs: {}\n",
        )],
        "Add CI",
    );
    // The clone's view of the base branch, which the seed reads.
    sh(&s.repo, &["fetch", "-q", "origin"]);
    file_task_as(
        &d,
        "An open task",
        "Do it.",
        false,
        TrustSource::Owner,
        true,
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let seed = cs::seed(&d, d.project(pid).unwrap());
    assert!(
        seed.contains(
            "- .github/workflows/ci.yml (name: Build and test): runs on pushes to main or pull \
             requests into it: yes"
        ),
        "{seed}"
    );
    assert!(seed.contains("An open task"), "{seed}");
    assert!(
        !seed.contains("{test_cmd}") && !seed.contains("{project}"),
        "{seed}"
    );
}
