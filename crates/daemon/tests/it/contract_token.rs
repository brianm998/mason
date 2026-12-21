// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2379: every contract socket needs its own session's token. Two task steps run with the
//! fake agent, each on its own socket. A call to B's socket with A's token, or with none, is
//! refused and changes nothing of B's; B's own token is accepted. Nothing here asserts a
//! duration.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use support::*;

const DEF: &str = r#"schema = 1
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
command = "true"
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"
"#;

const REFUSED: &str = "this contract socket belongs to another session";

/// An explorer that records its own socket and token, then waits for `go` before it plans.
fn explorer(rec: &Path) -> Value {
    json!([
        {"sh": format!(
            "printf '%s\\n%s\\n' \"$MASON_CONTRACT_SOCK\" \"$MASON_CONTRACT_TOKEN\" > {}/$MASON_TASK.env",
            rec.display())},
        {"sh": format!("while [ ! -f {}/go ] && kill -0 {owner} 2>/dev/null; do sleep 0.05; done", rec.display(), owner = std::process::id())},
        {"call": {"tool": "submit_plan", "args": {
            "summary": "add hello.txt", "files": ["hello.txt"], "approach": "write the file",
            "acceptance_criteria": ["hello.txt exists"]}}}
    ])
}

/// The socket and token a step's agent was given.
fn session_of(rec: &Path, t: TaskId) -> (PathBuf, String) {
    let file = rec.join(format!("{}.env", t.0));
    wait_for("the agent to record its session", 120, || {
        std::fs::read_to_string(&file).is_ok_and(|s| s.lines().count() == 2)
    });
    let text = std::fs::read_to_string(&file).unwrap();
    let mut l = text.lines();
    (
        PathBuf::from(l.next().unwrap()),
        l.next().unwrap().to_string(),
    )
}

fn call(sock: &Path, tool: &str, args: Value, token: Option<&str>) -> Value {
    let mut req = json!({"tool": tool, "args": args});
    if let Some(t) = token {
        req["token"] = json!(t);
    }
    let mut s = UnixStream::connect(sock).unwrap();
    writeln!(s, "{req}").unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn plan_args() -> Value {
    json!({"summary": "x", "files": ["a"], "approach": "y", "acceptance_criteria": ["z"]})
}

#[test]
fn a_call_needs_its_own_sessions_token() {
    let rec = tempfile::tempdir().unwrap();
    let script = json!({"steps": {
        "explore": [explorer(rec.path()), explorer(rec.path())],
        "develop": [develop_turn()]}});
    let s = Scratch::new("true", script);
    s.write_project("scratch", "true", "auto_retry = false\ntest_reruns = 0\n");
    s.push_files(&[(".mason/mason.toml", DEF)], "project setup");
    let d = s.start();
    let a = file_task(&d, "Task A");
    let b = file_task(&d, "Task B");

    let (sock_a, token_a) = session_of(rec.path(), a);
    let (sock_b, token_b) = session_of(rec.path(), b);
    assert_ne!(sock_a, sock_b);
    assert_ne!(token_a, token_b, "each run has its own token");

    // The directory of the sockets is the owner's alone.
    let mode = std::fs::metadata(d.cfg.sockets_dir())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700, "mode {mode:o}");

    let plan_b = d.task_dir(b).join("plan.json");
    // A's token on B's socket: nothing runs.
    for (tool, args) in [
        (
            "submit_review",
            json!({"verdict": "approve", "summary": "fine"}),
        ),
        (
            "submit_change",
            json!({"summary": "mine", "head": "abc1234"}),
        ),
        ("submit_plan", plan_args()),
        ("run_check", json!({"name": "build"})),
        (
            "file_proposal",
            json!({"title": "t", "body": "b", "evidence": "e"}),
        ),
    ] {
        let r = call(&sock_b, tool, args, Some(&token_a));
        assert_eq!(r, json!({"ok": false, "text": REFUSED}), "{tool}");
    }
    // No token at all, and an empty one.
    for t in [None, Some("")] {
        let r = call(&sock_b, "submit_plan", plan_args(), t);
        assert_eq!(r, json!({"ok": false, "text": REFUSED}));
    }
    assert!(!plan_b.exists(), "B's step recorded nothing");
    assert_eq!(state_of(&d, b), State::Exploring);

    // B's own token is accepted; A's own too, on A's socket.
    let r = call(
        &sock_b,
        "report_progress",
        json!({"message": "working"}),
        Some(&token_b),
    );
    assert_eq!(r["ok"], true, "{r}");
    let r = call(
        &sock_a,
        "report_progress",
        json!({"message": "working"}),
        Some(&token_a),
    );
    assert_eq!(r["ok"], true, "{r}");

    // The steps go on to their plans.
    std::fs::write(rec.path().join("go"), "").unwrap();
    wait_for("both plans", 300, || {
        d.task_dir(a).join("plan.json").exists() && plan_b.exists()
    });
}
