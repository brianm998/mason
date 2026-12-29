// SPDX-License-Identifier: GPL-3.0-or-later

//! `POST /sessions/{id}/handoff` (task 4273): what an app is given for an owner session, without
//! starting a turn. Nothing is opened here; the CLI's opener has its own unit tests.

use crate::support;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::usersession as us;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::*;

const SELF: &str = "[self]\nholds = \"review\"\nmax_open = 50\nper_week = 50\nmax_steps = 500\n";

fn call(d: &Arc<Daemon>, who: &str, id: u64) -> (u16, Value) {
    let (d, who) = (d.clone(), who.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/sessions/{id}/handoff"))
                .header("content-type", "application/json")
                .header("x-mason-as", who)
                .body(axum::body::Body::from("{}"))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

fn world() -> (Scratch, Arc<Daemon>) {
    let ask = json!([{"call": {"tool": "ask", "args": {
        "ask": "One hour or one day?",
        "why": "The ticket does not say and the notes are silent on it.",
        "options": [{"label": "One hour", "recommended": true}, {"label": "One day"}],
        "evidence": ["the ticket only says 'tokens expire'"],
        "key": ""
    }}}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [ask],
                         "chat": [[{"say": "I looked."}]]}}),
    );
    s.write_project("scratch", "true", SELF);
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

/// The answer's folder, brief text and the rest, with what every answer must hold checked.
fn handoff(d: &Arc<Daemon>, id: u64) -> (Value, PathBuf, String) {
    let before = d.store.owner_session(id).unwrap().unwrap();
    let messages = d.store.owner_messages(id, 0).unwrap().len();
    let (code, v) = call(d, "brian", id);
    assert_eq!(code, 200, "{v}");
    let after = d.store.owner_session(id).unwrap().unwrap();
    assert_eq!(
        (after.turns, after.state),
        (before.turns, before.state),
        "a turn was started"
    );
    assert_eq!(d.store.owner_messages(id, 0).unwrap().len(), messages);
    assert_eq!(v["provider"], "claude", "{v}");
    assert_eq!(v["account"], before.account.as_str(), "{v}");
    assert!(!v["host"].as_str().unwrap().is_empty(), "{v}");
    let folder = PathBuf::from(v["folder"].as_str().unwrap());
    let file = PathBuf::from(v["brief_file"].as_str().unwrap());
    assert_eq!(file.parent(), Some(folder.as_path()), "{v}");
    let name = file.file_name().unwrap().to_str().unwrap();
    let prompt = v["prompt"].as_str().unwrap();
    assert!(prompt.contains(name) && prompt.len() < 500, "{v}");
    let brief = std::fs::read_to_string(&file).unwrap();
    assert!(brief.contains("`mason task add`"), "{brief}");
    assert!(brief.contains("`mason task answer`"), "{brief}");
    assert!(brief.contains("only through its tasks"), "{brief}");
    assert!(!git_status(&folder).contains("mason-handoff"));
    (v, folder, brief)
}

fn git_status(folder: &Path) -> String {
    let out = std::process::Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=all"])
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a.canonicalize().unwrap() == b.canonicalize().unwrap()
}

#[test]
fn a_task_chat_resumes_its_agent_in_the_tasks_worktree_with_a_brief_git_does_not_see() {
    let (_s, d) = world();
    let t = file_task_as(&d, "Asks", "Please do it.", true, TrustSource::Owner, false);
    wait_state(&d, t, State::NeedsAttention, 60);
    let id = us::open_for_task(&d, t, "brian", true)
        .unwrap_or_else(|_| panic!("the session did not open"))
        .session
        .id;
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    us::post(&d, id, &format!("what did you find? {secret}"), "brian").unwrap();
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= 1)
    });
    let wt = d
        .project(d.world().unwrap().tasks[&t].project)
        .unwrap()
        .worktree(&d.cfg, t.0);
    let clean = git_status(&wt);

    let (v, folder, brief) = handoff(&d, id);
    assert!(same_dir(&folder, &wt), "{v}");
    assert_eq!(v["mode"], "resume", "{v}");
    assert_eq!(v["session"], "fake-claude-session", "{v}");
    assert!(brief.contains("Please do it."), "the draft: {brief}");
    assert!(brief.contains("what did you find?"), "{brief}");
    assert!(brief.contains("I looked."), "{brief}");
    assert!(!brief.contains(&secret), "{brief}");
    // A second handoff adds no second exclude line and leaves the tree as it was.
    handoff(&d, id);
    assert_eq!(git_status(&wt), clean);

    let (code, v) = call(&d, "stranger", id);
    assert_eq!(code, 403, "{v}");
}

#[test]
fn fresh_health_and_project_chats_are_new_ones_in_their_own_folders() {
    let (_s, d) = world();
    let pid = d.project_id_by_name("scratch").unwrap();
    let repo = d.project(pid).unwrap().path.clone();
    let account = d.account_of(pid).to_string();
    let now = now_ms();

    let health = d
        .store
        .add_owner_session(None, "health", &account, "mason", now)
        .unwrap();
    d.store
        .add_health("evidence", "k", Some(health), "the queue is stuck", now)
        .unwrap();
    let (v, folder, brief) = handoff(&d, health);
    assert!(same_dir(&folder, &repo), "{v}");
    assert_eq!(
        (v["mode"].as_str(), v["session"].is_null()),
        (Some("new"), true)
    );
    assert!(brief.contains("the queue is stuck"), "{brief}");
    assert_eq!(git_status(&folder), "");

    let problem = d
        .store
        .add_owner_session_for_project(pid.0, us::KIND_PROBLEM, &account, "brian", now)
        .unwrap();
    d.store
        .add_owner_message_kind(
            problem,
            "tool",
            "tool",
            "the base is red",
            &json!({"diagnosis": 1}).to_string(),
            now,
        )
        .unwrap();
    let (v, folder, brief) = handoff(&d, problem);
    assert!(!same_dir(&folder, &repo), "a diagnosis worktree: {v}");
    assert_eq!(
        (v["mode"].as_str(), v["session"].is_null()),
        (Some("new"), true)
    );
    assert!(brief.contains("the base is red"), "{brief}");
    assert_eq!(git_status(&folder), "");
}

#[test]
fn a_session_that_needs_masons_tools_is_refused() {
    let (_s, d) = world();
    for kind in ["newproject", "newproject_plan", "release-setup", "steps"] {
        let id = d
            .store
            .add_owner_session(None, kind, "default", "brian", now_ms())
            .unwrap();
        let (code, v) = call(&d, "brian", id);
        assert_eq!(code, 409, "{kind}: {v}");
        assert!(v.to_string().contains("MASON's own tools"), "{kind}: {v}");
    }
    let (code, v) = call(&d, "brian", 999);
    assert_eq!(code, 404, "{v}");
}
