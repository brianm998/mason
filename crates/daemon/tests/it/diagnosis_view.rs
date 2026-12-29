// SPDX-License-Identifier: GPL-3.0-or-later

//! The DIAGNOSIS view and the chat about a diagnosis (task 3291). A cause diagnosis runs with a
//! fake agent that says something, then waits on a file the test creates, then gives its verdict:
//! so the view is read while it runs, never after a time.

#![cfg(unix)]

use crate::support;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::*;
use mason_daemon::ci_watch::Source;
use mason_daemon::diagcause::{self, Started, Trigger};
use mason_daemon::diagview;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use support::*;

/// A CI that knows nothing.
struct Empty;

impl Source for Empty {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(vec![])
    }
    fn jobs(&self, _run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![])
    }
    fn log_tail(&self, _job: u64) -> Option<String> {
        None
    }
}

const SAYS: &str = "Reading the rejected push";

struct World {
    #[allow(dead_code)]
    s: Scratch,
    d: Arc<Daemon>,
    gate_dir: tempfile::TempDir,
    task: TaskId,
}

impl World {
    fn gate(&self) -> PathBuf {
        self.gate_dir.path().join("open")
    }
    fn open_gate(&self) {
        std::fs::write(self.gate(), "go").unwrap();
    }
    fn running_key(&self) -> String {
        wait_for("the diagnosis to be running", 180, || {
            diagview::running_key(&self.d, self.task.0).is_some()
        });
        diagview::running_key(&self.d, self.task.0).unwrap()
    }
    fn number(&self, key: &str) -> u64 {
        wait_for("the diagnosis to end with a row", 180, || {
            diagview::view(&self.d, key, 0, 1000).is_some_and(|v| v["number"].is_u64())
        });
        diagview::view(&self.d, key, 0, 1000).unwrap()["number"]
            .as_u64()
            .unwrap()
    }
}

/// A failed task and a cause diagnosis of it, begun and held at the gate.
fn world() -> World {
    let gate_dir = tempfile::tempdir().unwrap();
    let gate = gate_dir.path().join("open");
    let card = json!({
        "summary": "The hook refused the push once; trying again may work.",
        "quote": "Rejected",
        "cause": "environment",
        "evidence_lines": ["rejected by the hook"],
        "options": [
            {"label": "Retry now", "recommended": true, "actions": [
                {"action": "retry", "note": "again"},
                {"action": "wait_for", "task": 999}]},
            {"label": "Cancel", "recommended": false, "action": "cancel"}]
    });
    let mut script = happy_script();
    script["steps"]["diagnose"] = json!([[
        {"say": SAYS},
        {"sh": crate::support::gate_loop(&gate, "0.05")},
        {"call": {"tool": "submit_diagnosis", "args": card}}
    ]]);
    let at = gate_dir.path().display();
    script["steps"]["chat"] = json!([[
        {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {at}/prompt; pwd -P > {at}/cwd")},
        {"say": "I see the problem."}
    ]]);
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "auto_retry = true\ndiagnose = false\n",
    );
    s.push_files(&[("a.txt", "1")], "Merge branch 'mason/scratch/t1000'");
    let hook = s.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\necho 'rejected by the hook' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".to_string()];
        c.auto_retry_delays = vec![Duration::ZERO, Duration::ZERO];
        c.auto_retry_tick = Duration::from_secs(3600);
    });
    diagcause::set_source(&d, Arc::new(Empty));
    let task = file_task(&d, "Rejected");
    wait_for("the outside failure", 180, || {
        let k = task_of(&d, task);
        k.state == State::Failed && k.failure_class == Some(FailClass::Outside)
    });
    let pid = d.project_id_by_name("scratch").unwrap();
    let k = task_of(&d, task);
    let started = diagcause::start_cause(
        &d,
        diagcause::key_for_failure("scratch", &k.failure.unwrap_or_default()),
        pid,
        vec![task.0],
        StepRunId(mason_daemon::http::latest_run(&d.world().unwrap(), task)),
        Trigger::Landing,
    );
    assert_eq!(started.unwrap(), Started::Began);
    World {
        s,
        d,
        gate_dir,
        task,
    }
}

fn texts(v: &Value) -> Vec<(String, String)> {
    v["transcript"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["kind"].as_str().unwrap().to_string(),
                l["text"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn view_streams_a_running_diagnosis() {
    let w = world();
    let key = w.running_key();
    // While it runs: the agent's words are in the view, and it says it is running.
    wait_for("the agent's message in the view", 180, || {
        diagview::view(&w.d, &key, 0, 1000)
            .is_some_and(|v| texts(&v).contains(&("agent".to_string(), SAYS.to_string())))
    });
    let v = diagview::view(&w.d, &key, 0, 1000).unwrap();
    assert_eq!(v["state"], "running");
    assert_eq!(v["running"], true);
    assert_eq!(v["task"], w.task.0);
    assert!(v["ran_on"].as_str().is_some_and(|r| !r.is_empty()));
    // The task's own view links to it.
    assert_eq!(
        mason_daemon::diagnose::running(&w.d, w.task.0).map(|_| ()),
        Some(())
    );
    // Asking after the last line gives nothing new.
    let last = v["transcript"].as_array().unwrap().last().unwrap()["id"]
        .as_u64()
        .unwrap();
    let more = diagview::view(&w.d, &key, last, 1000).unwrap();
    assert!(more["transcript"].as_array().unwrap().is_empty());
    // It ends: the same key answers with the number, the verdict and the card, and the folder
    // is the numbered one with the transcript kept.
    w.open_gate();
    let n = w.number(&key);
    wait_for("the diagnosis to end", 180, || {
        diagview::view(&w.d, &key, 0, 1000).is_some_and(|v| v["running"] == false)
    });
    let done = diagview::view(&w.d, &n.to_string(), 0, 1000).unwrap();
    assert_eq!(done["state"], done["verdict"]);
    assert!(!done["card"].is_null(), "the card is in the view");
    let t = texts(&done);
    assert!(t.contains(&("agent".to_string(), SAYS.to_string())));
    assert!(
        t.last()
            .is_some_and(|(k, x)| k == "status" && x.contains("ended")),
        "{t:?}"
    );
    assert!(w
        .d
        .cfg
        .data_dir
        .join("diagnoses")
        .join(n.to_string())
        .join("transcript.jsonl")
        .exists());
    assert!(diagview::view(&w.d, "live-0-0", 0, 10).is_none());
}

fn chat(w: &World, id: &str) -> (mason_store::owner_sessions::OwnerSessionRow, bool) {
    // 409: the task's step is still running (a retry or the landing that failed is winding
    // down); wait for it to end, then ask again.
    let mut r = None;
    wait_for("the chat to open", 180, || {
        match diagview::chat(&w.d, id, "brian", &json!({})) {
            Ok(x) => {
                r = Some(x);
                true
            }
            Err((409, _)) => false,
            Err(e) => panic!("chat: {e:?}"),
        }
    });
    r.unwrap()
}

#[test]
fn chat_opens_one_owner_session_seeded_with_the_facts() {
    let w = world();
    let key = w.running_key();
    w.open_gate();
    let n = w.number(&key);
    let (s, created) = chat(&w, &n.to_string());
    assert!(created);
    assert_eq!(s.task, Some(w.task.0));
    assert_eq!(
        s.access, "read_only",
        "read-only unless the owner picks write"
    );
    let msgs = w.d.store.owner_messages(s.id, 0).unwrap();
    let seed = msgs
        .iter()
        .find(|m| m.text.starts_with(&format!("[diagnosis-chat {n}]")))
        .expect("the seed message");
    assert_eq!(seed.kind, "tool");
    // The facts the diagnosis was given, its transcript and its verdict.
    let row =
        w.d.store
            .diagnoses(None)
            .unwrap()
            .into_iter()
            .find(|r| r.id == n)
            .unwrap();
    let args: Value = serde_json::from_str(&row.args).unwrap();
    let facts = args["facts"].as_str().unwrap();
    assert!(
        seed.text.contains(&facts[..40.min(facts.len())]),
        "{}",
        seed.text
    );
    assert!(seed.text.contains(&format!("[agent] {SAYS}")));
    assert!(seed.text.contains(&format!("Its verdict: {}", row.verdict)));
}

#[test]
fn chat_twice_returns_the_same_session() {
    let w = world();
    let key = w.running_key();
    // Next to the running diagnosis: it is not stopped.
    let (a, first) = chat(&w, &key);
    assert!(first);
    let (b, again) = chat(&w, &key);
    assert!(!again);
    assert_eq!(a.id, b.id);
    assert_eq!(
        diagview::view(&w.d, &key, 0, 10).unwrap()["state"],
        "running"
    );
    assert_eq!(
        diagview::view(&w.d, &key, 0, 10).unwrap()["chat_session"],
        a.id
    );
    // When it has ended, its number finds the same chat.
    w.open_gate();
    let n = w.number(&key);
    let (c, third) = chat(&w, &n.to_string());
    assert!(!third);
    assert_eq!(c.id, a.id);
    let seeds =
        w.d.store
            .owner_messages(a.id, 0)
            .unwrap()
            .iter()
            .filter(|m| m.text.starts_with("[diagnosis-chat"))
            .count();
    assert_eq!(seeds, 1, "one seed, not one per call");
}

#[test]
fn a_chat_about_a_project_problem_is_a_session_of_the_project() {
    let w = world();
    let args = json!({"kind": "problem", "key": "base:scratch:x", "project": "scratch",
        "problem_line": "main is red", "facts": "FACT: the build fails on main", "tasks": []});
    let n =
        w.d.store
            .add_diagnosis(
                0,
                "problem",
                &args.to_string(),
                "pending",
                mason_daemon::daemon::now_ms(),
                0,
            )
            .unwrap();
    let (s, created) = chat(&w, &n.to_string());
    assert!(created);
    assert_eq!((s.task, s.kind.as_str()), (None, "problem"));
    assert_eq!(s.project, w.d.project_id_by_name("scratch").map(|p| p.0));
    assert_eq!(s.access, "read_only");
    let seed =
        w.d.store
            .owner_messages(s.id, 0)
            .unwrap()
            .pop()
            .unwrap()
            .text;
    assert!(seed.starts_with(&format!("[diagnosis-chat {n}]")), "{seed}");
    assert!(seed.contains("main is red"), "{seed}");
    assert!(seed.contains("FACT: the build fails on main"), "{seed}");
    let wt = diagcause::diag_worktree(&w.d, n);
    assert_eq!(
        mason_landing::git::run(&wt, &["branch", "--show-current"])
            .unwrap()
            .trim(),
        format!("claude/diag-{n}")
    );
    // Asking again, and the view, find the same session.
    let (again, created) = chat(&w, &n.to_string());
    assert!(!created);
    assert_eq!(again.id, s.id);
    let v = diagview::view(&w.d, &n.to_string(), 0, 10).unwrap();
    assert_eq!(v["chat_session"], s.id);
    // The first turn runs in that worktree and is given the seed.
    mason_daemon::usersession::post(&w.d, s.id, "What is wrong?", "brian").unwrap();
    wait_for("the reply", 180, || {
        w.d.store
            .owner_session(s.id)
            .unwrap()
            .is_some_and(|s| s.turns >= 1 && s.state == "open")
    });
    let read = |f: &str| std::fs::read_to_string(w.gate_dir.path().join(f)).unwrap();
    let prompt = read("prompt");
    assert!(prompt.contains("FACT: the build fails on main"), "{prompt}");
    assert!(prompt.ends_with("What is wrong?"), "{prompt}");
    assert_eq!(
        PathBuf::from(read("cwd").trim()),
        wt.canonicalize().unwrap()
    );
}
