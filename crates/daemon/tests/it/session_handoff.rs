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

// --- Holding the task until Done (task 4274) -------------------------------------------------

fn post_to(d: &Arc<Daemon>, id: u64, route: &str, body: Value) -> (u16, Value) {
    let d = d.clone();
    let route = format!("/sessions/{id}/{route}");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(route)
                .header("content-type", "application/json")
                .header("x-mason-as", "brian")
                .body(axum::body::Body::from(body.to_string()))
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

/// The caller reports that the app was opened.
fn opened(d: &Arc<Daemon>, id: u64) {
    let (code, v) = post_to(d, id, "handoff", json!({"opened": true}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["session"]["state"], "handed_off", "{v}");
    assert_eq!(v["session"]["handoff"]["app"], "Claude", "{v}");
}

fn holding_world(develop: Value) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()], "develop": develop,
                         "chat": [[{"say": "I looked."}]]}}),
    );
    s.write_project("scratch", "test -f hello.txt", SELF);
    let d = s.start_with(owner);
    (s, d)
}

fn owner(c: &mut mason_daemon::config::DaemonConfig) {
    c.owner_names = vec!["brian".to_string()];
}

fn ask_turn() -> Value {
    json!([{"call": {"tool": "ask", "args": {
        "ask": "One hour or one day?",
        "why": "The ticket does not say and the notes are silent on it.",
        "options": [{"label": "One hour", "recommended": true}, {"label": "One day"}],
        "evidence": ["the ticket only says 'tokens expire'"],
        "key": ""
    }}}])
}

/// A task waiting on its question, and its open session.
fn asking(d: &Arc<Daemon>, title: &str) -> (TaskId, u64) {
    let t = file_task_as(d, title, "Please do it.", true, TrustSource::Owner, false);
    wait_state(d, t, State::NeedsAttention, 60);
    let id = us::open_for_task(d, t, "brian", true)
        .unwrap_or_else(|_| panic!("the session did not open"))
        .session
        .id;
    (t, id)
}

fn answer(d: &Arc<Daemon>, t: TaskId) {
    let task = d.world().unwrap().tasks[&t].clone();
    let (_, hash) = mason_daemon::attention::card_of(d, &task).unwrap();
    mason_daemon::attention::answer(d, t, "1", &hash, "brian").unwrap();
}

fn why(d: &Arc<Daemon>, t: TaskId) -> String {
    let w = d.world().unwrap();
    mason_daemon::views::Ctx::new(d, &w)
        .row(&w.tasks[&t])
        .why_waiting
}

const HELD: &str = "the session is open in Claude; Done releases it";

fn agent_starts(s: &Scratch) -> usize {
    std::fs::read_to_string(format!("{}.argv", s.script.display()))
        .unwrap_or_default()
        .lines()
        .count()
}

#[test]
fn a_handed_off_session_holds_its_own_task_and_no_other_until_done() {
    let (s, d) = holding_world(json!([ask_turn(), develop_turn()]));
    let (t, id) = asking(&d, "Held");

    // An app that did not open was never reported: nothing is held.
    handoff(&d, id);
    assert!(us::hold(&d, t).is_none());
    assert_eq!(d.store.owner_session(id).unwrap().unwrap().state, "open");

    opened(&d, id);
    let (code, v) = post_to(&d, id, "messages", json!({"text": "hello"}));
    assert_eq!(code, 409, "{v}");
    assert!(v.to_string().contains("open in Claude"), "{v}");

    // The state and the time survive a restart, and the monitors get them.
    let since = d.store.owner_session(id).unwrap().unwrap().handoff();
    d.shut_down();
    drop(d);
    let d = s.start_with(owner);
    assert_eq!(d.store.owner_session(id).unwrap().unwrap().handoff(), since);
    let w = d.world().unwrap();
    let header = mason_daemon::views::Ctx::new(&d, &w).header("");
    let active = header.active_sessions.iter().find(|a| a.id == id).unwrap();
    assert_eq!(
        (active.handoff_app.as_str(), active.handoff_ms),
        ("Claude", since.unwrap().1)
    );

    answer(&d, t);
    wait_for("the hold", 60, || why(&d, t) == HELD);
    let held_at = agent_starts(&s);

    // Another task goes on, to its question and past it.
    let other = file_task_as(&d, "Free", "Please.", true, TrustSource::Owner, false);
    wait_state(&d, other, State::NeedsAttention, 60);
    answer(&d, other);
    wait_state(&d, other, State::Landed, 90);
    assert_eq!(why(&d, t), HELD);
    let before_done = agent_starts(&s);
    assert_eq!(before_done, held_at + 2, "only the other task's agent ran");

    let (code, v) = post_to(&d, id, "done", json!({}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["session"]["state"], "open", "{v}");
    assert!(v["session"]["handoff"].is_null(), "{v}");
    wait_for("the held step", 90, || agent_starts(&s) > before_done);

    let (code, v) = post_to(&d, id, "done", json!({}));
    assert_eq!(code, 409, "{v}");
    let (code, v) = post_to(&d, id, "messages", json!({"text": "hello"}));
    assert_eq!(code, 200, "{v}");
    wait_for("the reply", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= 1)
    });
}

#[test]
fn a_hand_off_ends_after_idle_end_h_and_never_with_0() {
    let hour = 3_600_000;
    for hours in [24, 0] {
        let s = Scratch::new("true", json!({"turns": []}));
        s.write_project("scratch", "true", SELF);
        let d = s.start_with(|c| c.idle_end_h = hours);
        let pid = d.project_id_by_name("scratch").unwrap();
        let account = d.account_of(pid).to_string();
        let id = d
            .store
            .add_owner_session(None, "health", &account, "mason", now_ms())
            .unwrap();
        let at = now_ms();
        assert!(d.store.hand_off_owner_session(id, "claude", at).unwrap());

        assert!(us::end_idle(&d, at + 23 * hour).is_empty());
        let row = d.store.owner_session(id).unwrap().unwrap();
        assert!(row.handoff().is_some());

        // Released, not ended.
        assert!(us::end_idle(&d, at + 25 * hour).is_empty());
        let row = d.store.owner_session(id).unwrap().unwrap();
        let notices = d.store.owner_messages(id, 0).unwrap();
        if hours == 0 {
            assert!(row.handoff().is_some(), "{row:?}");
            assert!(notices.is_empty(), "{notices:?}");
        } else {
            assert_eq!(row.state, "open");
            assert!(notices[0].text.contains("after 24 h"), "{notices:?}");
        }
    }
}

#[test]
fn a_hand_off_beside_a_running_step_asks_first_and_does_not_stop_it() {
    let gate = tempfile::Builder::new()
        .prefix("gate")
        .tempdir_in("/tmp")
        .unwrap();
    let open = gate.path().join("open");
    let mut gated = vec![json!({"sh": gate_loop(&open, "0.05")})];
    gated.extend(develop_turn().as_array().unwrap().clone());
    let (s, d) = holding_world(json!([ask_turn(), gated]));
    let (t, id) = asking(&d, "Running");
    answer(&d, t);
    wait_for("the step's agent", 60, || agent_starts(&s) >= 2);

    let (code, v) = post_to(&d, id, "handoff", json!({}));
    assert_eq!(
        (code, v["step_running"].as_bool()),
        (409, Some(true)),
        "{v}"
    );
    let (code, v) = post_to(&d, id, "handoff", json!({"confirm": true}));
    assert_eq!(code, 200, "{v}");
    opened(&d, id);
    std::fs::write(&open, "").unwrap();
    wait_state(&d, t, State::Landed, 90);
}
