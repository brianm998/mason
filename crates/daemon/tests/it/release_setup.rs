// SPDX-License-Identifier: GPL-3.0-or-later

//! The release-setup session (task 1692, decision 1878): an owner session about a project, with
//! `file_task` and `setup_progress` in its contract. The agent is scripted; nothing here waits for a
//! time, only for the events the session stores.

use crate::support;
use mason_core::TrustSource;
use mason_daemon::daemon::now_ms;
use mason_daemon::releases::view::setting_up_view;
use mason_daemon::{release_setup as rs, usersession as us, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

fn turn() -> Value {
    json!([
        {"call": {"tool": "setup_progress", "args": {"step": "inventory", "state": "done"}}},
        {"call": {"tool": "file_task", "args": {"kind": "code", "title": "Add a release workflow",
            "body": "Add the release workflow the setup plan describes."}}},
        {"call": {"tool": "file_task", "args": {"kind": "owner_action", "title": "Add the signing secret",
            "summary": "Signing the first release needs it; only the owner has the key.",
            "checklist": [{"name": "SIGNING_KEY", "scope": "repo", "how": "Add it as a repository secret"}]}}},
        {"say": "Filed one code task and one owner-action task."}
    ])
}

fn world(extra: &str, script: Value) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {"release-setup": [script]}}));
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

fn ids(d: &Arc<Daemon>, id: u64) -> Vec<u64> {
    d.store
        .owner_messages(id, 0)
        .unwrap()
        .iter()
        .map(|m| m.id)
        .collect()
}

#[test]
fn a_setup_session_belongs_to_the_project_files_tasks_and_is_the_same_conversation_when_reopened() {
    let (_s, d) = world("", turn());
    let pid = d.project_id_by_name("scratch").unwrap();
    let started = rs::start(&d, "scratch", "brian").unwrap();
    let sid = sid_of(&started);
    assert_eq!(started["session"]["created"], true);
    let row = d.store.owner_session(sid).unwrap().unwrap();
    assert_eq!(row.kind, "release-setup");
    assert_eq!((row.task, row.project), (None, Some(pid.0)));
    // A second start is the session already open.
    let again = rs::start(&d, "scratch", "brian").unwrap();
    assert_eq!(
        (sid_of(&again), again["session"]["created"].clone()),
        (sid, json!(false))
    );

    wait_idle(&d, sid);
    // One code task and one owner-action task, through the session.
    let w = d.world().unwrap();
    let mut titles: Vec<(String, bool)> = w
        .tasks
        .values()
        .map(|t| (t.title.clone(), w.owner_actions.contains_key(&t.id)))
        .collect();
    titles.sort();
    assert_eq!(
        titles,
        vec![
            ("Add a release workflow".to_string(), false),
            ("Add the signing secret".to_string(), true)
        ]
    );

    // The card shows the setting-up state with its progress.
    let (open_id, items) = rs::open_progress(&d, &w, "scratch").unwrap();
    assert_eq!(open_id, sid);
    let state = |n: &str| items.iter().find(|(s, _)| *s == n).unwrap().1.clone();
    assert_eq!(state("inventory"), "done");
    assert_eq!(state("tasks_filed"), "doing");
    assert_eq!(state("owner_actions"), "doing");
    assert_eq!(state("plan"), "pending");
    assert_eq!(items.len(), 7);
    let v = setting_up_view("scratch", &items);
    assert_eq!(v.setup, mason_protocol::SetupState::SetupSettingUp as i32);
    assert_eq!(v.trains[0].plan.as_ref().unwrap().total, 7);
    assert!(v.trains[0]
        .outlook
        .starts_with("inventory: done · decisions: pending"));

    // Reopening returns the same conversation: the same session, the same messages.
    let before = (
        ids(&d, sid),
        d.store.owner_session(sid).unwrap().unwrap().adapter_session,
    );
    let opened = rs::open(&d, "scratch", "brian").unwrap();
    assert_eq!(sid_of(&opened), sid);
    let after = (
        ids(&d, sid),
        d.store.owner_session(sid).unwrap().unwrap().adapter_session,
    );
    assert_eq!(before, after);

    // A restart marks a turn in flight interrupted and keeps the session, open and reopenable.
    d.store.set_owner_session_state(sid, "working", 1).unwrap();
    d.store.interrupt_owner_sessions(now_ms()).unwrap();
    let s = d.store.owner_session(sid).unwrap().unwrap();
    assert_eq!(s.state, "open");
    assert_eq!(sid_of(&rs::open(&d, "scratch", "brian").unwrap()), sid);

    // It ends by idle_end_h like any owner session, and open brings it back (the same id).
    let ended = us::end_idle(&d, now_ms() + 25 * 3_600_000);
    assert_eq!(ended, vec![sid]);
    assert!(rs::open_progress(&d, &d.world().unwrap(), "scratch").is_none());
    assert_eq!(sid_of(&rs::open(&d, "scratch", "brian").unwrap()), sid);
    assert_eq!(d.store.owner_session(sid).unwrap().unwrap().state, "open");
}

#[test]
fn a_filing_selfguard_refuses_is_refused_and_no_task_is_made() {
    let gate = tempfile::tempdir().unwrap();
    let gate_file = gate.path().join("go");
    let hold =
        json!([{"sh": format!("while [ ! -f {} ]; do sleep 0.05; done", gate_file.display())}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"release-setup": [[{"say": "ready"}]], "explore": [hold]}}),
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
    let sid = sid_of(&rs::start(&d, "scratch", "brian").unwrap());
    wait_idle(&d, sid);
    let before = d.world().unwrap().tasks.len();
    let code = json!({"kind": "code", "title": "Add a release workflow", "body": "Do it."});
    let e = rs::file_task(&d, sid, &code).unwrap_err();
    assert!(e.contains("self-tasks are open"), "{e}");
    let items = json!({"kind": "owner_action", "title": "Add the secret",
        "summary": "The release needs it; only the owner has it.",
        "checklist": [{"name": "KEY", "scope": "repo", "how": "Add it"}]});
    assert!(rs::file_task(&d, sid, &items).is_err());
    assert_eq!(d.world().unwrap().tasks.len(), before);
    let said = d.store.owner_messages(sid, 0).unwrap();
    assert!(said.iter().any(|m| m.text.contains("filing refused")));
    std::fs::write(&gate_file, "").unwrap();
}

#[test]
fn a_setup_filing_is_not_held_to_the_weeks_allowance_or_the_step_limit_for_agents() {
    let gate = tempfile::tempdir().unwrap();
    let gate_file = gate.path().join("go");
    let hold =
        json!([{"sh": format!("while [ ! -f {} ]; do sleep 0.05; done", gate_file.display())}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"release-setup": [[{"say": "ready"}]], "explore": [hold]}}),
    );
    s.write_project("scratch", "true", "[self]\nper_week = 1\nmax_steps = 1\n");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    // An agent has filed this week's whole allowance.
    file_task_as(
        &d,
        "A self task",
        "Hold.",
        false,
        TrustSource::OwnerAgent,
        false,
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let e = mason_daemon::selfguard::check_filing_as(&d, pid, TrustSource::OwnerAgent).unwrap_err();
    assert!(e.contains("filed this week"), "{e}");
    // ...and once its explore step starts, the period's agent steps are at the limit too,
    // which holds the health session's filings.
    wait_for("the agent task's explore step counts", 120, || {
        mason_daemon::selfguard::check_filing_health(&d, pid)
            .is_err_and(|e| e.contains("agent steps"))
    });
    let sid = sid_of(&rs::start(&d, "scratch", "brian").unwrap());
    wait_idle(&d, sid);
    let before = d.world().unwrap().tasks.len();
    let code = json!({"kind": "code", "title": "Add a release workflow", "body": "Do it."});
    let filed = rs::file_task(&d, sid, &code).unwrap();
    assert!(filed.starts_with("filed task #"), "{filed}");
    let items = json!({"kind": "owner_action", "title": "Add the secret",
        "summary": "The release needs it; only the owner has it.",
        "checklist": [{"name": "KEY", "scope": "repo", "how": "Add it"}]});
    let filed = rs::file_task(&d, sid, &items).unwrap();
    assert!(filed.starts_with("filed owner-action task #"), "{filed}");
    assert_eq!(d.world().unwrap().tasks.len(), before + 2);
    std::fs::write(&gate_file, "").unwrap();
}

#[test]
fn only_a_setup_session_of_a_known_project_starts() {
    let (_s, d) = world("", json!([{"say": "ready"}]));
    assert_eq!(rs::start(&d, "nope", "brian").unwrap_err().0, 404);
    assert_eq!(rs::open(&d, "scratch", "brian").unwrap_err().0, 404);
}
