// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner chat's one message model (task 1620): live partial text, every kind of row, Stop.
//! Turns wait on files the test creates, never on a time.

use crate::support;
use mason_daemon::usersession as us;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::*;

fn gate_dir() -> (tempfile::TempDir, PathBuf) {
    let g = tempfile::Builder::new()
        .prefix("gate")
        .tempdir_in("/tmp")
        .unwrap();
    let p = g.path().join("open");
    (g, p)
}

fn wait_for_file(gate: &Path) -> Value {
    json!({"sh": format!("while [ ! -f {} ]; do sleep 0.05; done", gate.display())})
}

/// A world with a task that has run no agent, and an open session about it.
fn world(chat: Value) -> (Scratch, Arc<Daemon>, u64) {
    let s = Scratch::new("true", json!({"steps": {"chat": chat}}));
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    let t = file_task_as(
        &d,
        "Quiet",
        "Body.",
        false,
        mason_core::TrustSource::Owner,
        true,
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let wt = d.project(pid).unwrap().worktree(&d.cfg, t.0);
    std::fs::create_dir_all(&wt).unwrap();
    let id = match us::open_for_task(&d, t, "brian", true) {
        Ok(o) => o.session.id,
        Err(_) => panic!("the session did not open"),
    };
    (s, d, id)
}

fn wait_idle(d: &Arc<Daemon>, id: u64, turns: u32) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= turns)
    });
}

fn partial(d: &Arc<Daemon>, id: u64) -> String {
    d.owner_partial
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .unwrap_or_default()
}

fn argv(s: &Scratch) -> Vec<String> {
    std::fs::read_to_string(format!("{}.argv", s.script.display()))
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn text_arrives_as_partial_then_as_the_stored_agent_message() {
    let (_g, gate) = gate_dir();
    let (_s, d, id) = world(json!([[
        {"delta": "Hel"}, {"delta": "lo"}, wait_for_file(&gate), {"say": "Hello there"}
    ]]));
    let mut bus = d.session_bus.subscribe();
    us::post(&d, id, "hi", "brian").unwrap();
    wait_for("the partial text", 60, || partial(&d, id) == "Hello");
    // While it is partial nothing of it is stored.
    let kinds: Vec<String> = d
        .store
        .owner_messages(id, 0)
        .unwrap()
        .into_iter()
        .map(|m| m.kind)
        .filter(|k| k != "status")
        .collect();
    assert_eq!(kinds, ["owner"]);
    std::fs::write(&gate, "").unwrap();
    wait_idle(&d, id, 1);
    assert_eq!(partial(&d, id), "");
    let m = d.store.owner_messages(id, 0).unwrap();
    let a = m
        .iter()
        .find(|m| m.kind == "agent")
        .expect("an agent message");
    assert_eq!((a.role.as_str(), a.text.as_str()), ("agent", "Hello there"));
    // The sockets were told: the owner's message, the agent's, and that the turn is over.
    let mut pushes = vec![];
    while let Ok(p) = bus.try_recv() {
        pushes.push(p);
    }
    assert!(pushes
        .iter()
        .any(|p| p.rows.iter().any(|r| r.kind == "owner")));
    assert!(pushes.iter().any(|p| p
        .rows
        .iter()
        .any(|r| r.kind == "agent" && r.text == "Hello there")));
    let last = pushes.last().unwrap();
    assert!(!last.working && last.partial.is_empty());
    assert!(pushes[0].working);
}

#[test]
fn tool_edit_plan_and_status_rows_carry_their_meta() {
    let todo = |s: &str| json!({"todo": [{"content": s, "status": "in_progress"}]});
    let (_s, d, id) = world(json!([[
        {"tool": {"name": "Read", "input": {"file_path": "a.rs"}}},
        {"tool": {"name": "Edit", "input": {"file_path": "a.rs", "old_string": "x", "new_string": "y"}}},
        todo("first"), todo("second"),
        {"say": "done"}
    ]]));
    us::post(&d, id, "go", "brian").unwrap();
    wait_idle(&d, id, 1);
    let m = d.store.owner_messages(id, 0).unwrap();
    let of = |k: &str| -> Vec<&mason_store::owner_sessions::OwnerMessageRow> {
        m.iter().filter(|m| m.kind == k).collect()
    };
    let meta = |r: &mason_store::owner_sessions::OwnerMessageRow| -> Value {
        serde_json::from_str(&r.meta).unwrap()
    };
    let tools = of("tool");
    assert_eq!(meta(tools[0])["name"], "Read");
    assert!(meta(tools[0])["input"].as_str().unwrap().contains("a.rs"));
    let edits = of("edit");
    assert_eq!(edits.len(), 1);
    let e = meta(edits[0]);
    assert_eq!(
        (e["path"].as_str(), e["old"].as_str(), e["new"].as_str()),
        (Some("a.rs"), Some("x"), Some("y"))
    );
    // Two todo lists in one turn: one plan row, with the last.
    let plans = of("plan");
    assert_eq!(plans.len(), 1);
    assert_eq!(meta(plans[0])["items"][0]["text"], "second");
    // One status row for the turn, with the model and the final figures.
    let status = of("status");
    assert_eq!(status.len(), 1);
    let st = meta(status[0]);
    assert_eq!(st["model"], "claude-fake");
    assert_eq!(st["tokens"]["output"], 50);
    // The older role stays for older clients.
    assert!(m
        .iter()
        .filter(|m| m.kind != "owner" && m.kind != "agent")
        .all(|m| m.role == "tool"));
}

#[test]
fn stop_keeps_the_session_open_and_the_next_message_resumes_it() {
    let (_g, gate) = gate_dir();
    let (s, d, id) = world(json!([
        [wait_for_file(&gate), {"say": "never seen"}],
        [{"say": "after the stop"}]
    ]));
    // Nothing to stop yet.
    assert_eq!(us::stop(&d, id), Ok(false));
    us::post(&d, id, "start", "brian").unwrap();
    // The agent has said its model (its first line), so its session id is known.
    wait_for("the turn to be in flight", 60, || {
        d.owner_turns.lock().unwrap().contains_key(&id)
            && d.store
                .owner_messages(id, 0)
                .unwrap()
                .iter()
                .any(|m| m.kind == "status")
    });
    assert_eq!(us::stop(&d, id), Ok(true));
    wait_idle(&d, id, 1);
    let st = d.store.owner_session(id).unwrap().unwrap();
    assert_eq!(st.state, "open");
    assert!(
        !st.adapter_session.is_empty(),
        "the adapter session is kept"
    );
    let m = d.store.owner_messages(id, 0).unwrap();
    let n = m.iter().find(|m| m.kind == "notice").expect("a notice");
    assert_eq!(n.text, "stopped by the owner");
    assert!(n.meta.contains("stopped"));
    assert!(!m.iter().any(|m| m.text == "never seen"));
    // The next message resumes the same adapter session.
    us::post(&d, id, "go on", "brian").unwrap();
    wait_idle(&d, id, 2);
    let a = argv(&s);
    assert_eq!(a.len(), 2, "{a:?}");
    assert!(
        a[1].contains(&format!("--resume {}", st.adapter_session)),
        "{a:?}"
    );
    let m = d.store.owner_messages(id, 0).unwrap();
    assert_eq!(
        m.iter().rfind(|m| m.kind == "agent").unwrap().text,
        "after the stop"
    );
    // Let the abandoned script finish.
    std::fs::write(&gate, "").unwrap();
}
