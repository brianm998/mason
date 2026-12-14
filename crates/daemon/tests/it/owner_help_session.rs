// SPDX-License-Identifier: GPL-3.0-or-later

//! s2723: an owner option with `open_session`, `owner_steps` and `retry` has one help chat. The
//! Instructions dialog opens it (in the task's worktree, or the fresh base one), Done retries the
//! task once without opening a second session, and the retry note carries the steps and what the
//! chat changed. Nothing here asserts a duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::{attention, ownersteps, Daemon};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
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

struct World {
    _s: Scratch,
    rec: tempfile::TempDir,
    gate: tempfile::TempDir,
    d: Arc<Daemon>,
}

fn world() -> World {
    let rec = tempfile::tempdir().unwrap();
    let gate = tempfile::tempdir().unwrap();
    let steps = json!({"explore": vec![explore_turn(); 6], "develop": vec![turn(rec.path()); 12]});
    let s = Scratch::new("false", json!({"steps": steps}));
    s.write_project("scratch", "false", "auto_retry = false\ndiagnose = false\n");
    s.push_files(&[(".mason/mason.toml", &def(gate.path()))], "project setup");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    World {
        _s: s,
        rec,
        gate,
        d,
    }
}

impl World {
    fn prompts(&self) -> Vec<String> {
        std::fs::read_to_string(self.rec.path().join("dev.txt"))
            .unwrap_or_default()
            .split(END)
            .map(str::to_string)
            .filter(|p| !p.trim().is_empty())
            .collect()
    }
}

/// A failed task whose diagnosis card has one owner option: steps, then `open_session` at
/// `place`, then `retry`. Returns the task, the card's hash and the diagnosis id.
fn card(w: &World, place: &str) -> (TaskId, String, u64) {
    let d = &w.d;
    let t = file_task(d, "Help chat");
    wait_state(d, t, State::Failed, 600);
    let submission = json!({"summary": "the gate file is missing", "options": [
        {"label": "You write the gate file; then MASON retries", "recommended": true,
         "owner_steps": [{"host": "any", "run": "touch gate/ok", "why": "the test step needs it",
                          "expect": "no output"}],
         "actions": [
            {"action": "open_session", "where": place, "brief": "HELP-BRIEF write the gate"},
            {"action": "retry", "step": "develop", "note": "DIAG-NOTE gate written"}]},
        {"label": "Cancel the task", "recommended": false, "action": "cancel"}]});
    mason_daemon::diagnose::record_verdict(d, t, submission);
    let (_, hash) = attention::card_of(d, &task_of(d, t)).expect("a card");
    let id = d.store.diagnoses(Some(t.0)).unwrap().last().unwrap().id;
    (t, hash, id)
}

fn sessions_opened(d: &Arc<Daemon>) -> u64 {
    let m = attention::metrics(d, 0);
    m["by_kind"]["open_session"].as_u64().unwrap_or(0)
}

fn work_dir(d: &Arc<Daemon>, t: TaskId, base: Option<u64>) -> PathBuf {
    match base {
        Some(id) => mason_daemon::diagcause::diag_worktree(d, id),
        None => d
            .project(task_of(d, t).project)
            .unwrap()
            .worktree(&d.cfg, t.0),
    }
}

/// Run the whole path for `place` and give back the retry note the develop agent was told.
fn run(place: &str) -> (World, TaskId, u64, String) {
    let w = world();
    let d = w.d.clone();
    let (t, hash, id) = card(&w, place);
    let base = (place == "base").then_some(id);

    // The dialog opens the help chat: one task session, the same one on a second open.
    let opened = ownersteps::open_session(&d, t, 1, "brian").unwrap();
    let sid = opened["session"]["id"].as_u64().unwrap();
    assert_eq!(opened["session"]["kind"], "task");
    assert_eq!(opened["session"]["created"], true);
    assert_eq!(opened["session"]["access"], "write");
    let again = ownersteps::open_session(&d, t, 1, "brian").unwrap();
    assert_eq!(again["session"]["id"].as_u64().unwrap(), sid);
    assert_eq!(again["session"]["created"], false);
    let target = ownersteps::help_target(&d, sid).expect("a help chat");
    assert_eq!(target.base, base.is_some());
    assert_eq!(target.hash, hash);
    let seed = ownersteps::help_seed(&d, sid).unwrap();
    assert!(seed.contains("HELP-BRIEF write the gate"), "{seed}");
    assert!(seed.contains("touch gate/ok"), "{seed}");
    assert!(seed.contains("revise_steps"), "{seed}");
    assert_eq!(sessions_opened(&d), 1);

    // The chat changes a file in its worktree.
    let dir = work_dir(&d, t, base);
    assert!(dir.exists(), "{}", dir.display());
    std::fs::write(dir.join("helped.txt"), "by the chat\n").unwrap();
    support::sh(&dir, &["add", "helped.txt"]);

    // Done: retried once, no second session.
    std::fs::write(w.gate.path().join("ok"), "").unwrap();
    let run = json!({"version": 0, "steps": [{"status": "done", "note": "NOTE-DONE"}]});
    attention::answer_with_steps(
        &d,
        t,
        "You write the gate file; then MASON retries",
        &hash,
        "brian",
        None,
        Some(&run),
    )
    .unwrap();
    assert_eq!(sessions_opened(&d), 1, "a second session was opened");
    assert_eq!(d.store.owner_session(sid).unwrap().unwrap().state, "ended");
    wait_state(&d, t, State::Landed, 600);
    let notes = w.prompts();
    let next = notes.get(1).cloned().unwrap_or_default();
    (w, t, id, next)
}

#[test]
fn the_help_chat_is_the_open_session_and_done_retries_once_with_its_diffstat() {
    let (_w, _t, _id, next) = run("task");
    assert!(next.contains("DIAG-NOTE gate written"), "{next}");
    assert!(next.contains("Owner steps run"), "{next}");
    assert!(next.contains("NOTE-DONE"), "{next}");
    assert!(next.contains("Help chat #"), "{next}");
    assert!(next.contains("helped.txt"), "{next}");
}

#[test]
fn a_base_help_chat_works_on_the_diag_branch_and_the_note_names_it() {
    let (_w, _t, id, next) = run("base");
    assert!(next.contains("Owner steps run"), "{next}");
    assert!(next.contains(&format!("claude/diag-{id}")), "{next}");
    assert!(next.contains("helped.txt"), "{next}");
}

#[test]
fn done_is_refused_while_the_help_chat_is_replying() {
    let w = world();
    let d = w.d.clone();
    let (t, hash, id) = card(&w, "task");
    let sid = ownersteps::open_session(&d, t, 1, "brian").unwrap()["session"]["id"]
        .as_u64()
        .unwrap();
    d.store
        .set_owner_session_state(sid, "working", mason_daemon::daemon::now_ms())
        .unwrap();
    let run = json!({"version": 0, "steps": [{"status": "done"}]});
    let e = attention::answer_with_steps(
        &d,
        t,
        "You write the gate file; then MASON retries",
        &hash,
        "brian",
        None,
        Some(&run),
    )
    .unwrap_err();
    assert_eq!(e.0, 409);
    assert!(e.1.contains("the help chat is still replying"), "{}", e.1);
    let row = d.store.diagnoses(Some(t.0)).unwrap();
    assert_eq!(row.iter().find(|r| r.id == id).unwrap().status, "pending");
    // Once it has finished, Done goes through.
    d.store
        .set_owner_session_state(sid, "open", mason_daemon::daemon::now_ms())
        .unwrap();
    attention::answer_with_steps(
        &d,
        t,
        "You write the gate file; then MASON retries",
        &hash,
        "brian",
        None,
        Some(&run),
    )
    .unwrap();
}
