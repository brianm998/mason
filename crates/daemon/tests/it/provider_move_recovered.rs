// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the daemon is killed with SIGKILL while its agent's step host keeps running.

//! A session recovered after a daemon restart, at an account that is held for a limit, is a
//! provider wait like any other: `task move` accepts it, `[llm] move_after` moves it, and a task
//! whose session is running says why it cannot be moved. Two fake-claude accounts. The first
//! develop turn stays mid-session until the test releases a gate (it is live in a step host when
//! the daemon is killed); the second turn, on the other account, records the prompt it got.
//! Nothing is timed: the tests poll for state.

use crate::support::*;
use serde_json::{json, Value};
use std::path::Path;

const PROVIDERS: &str =
    "[provider.a]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 1\n\
     [provider.b]\nadapter = \"claude\"\nbilling = \"subscription\"\nsessions = 1\npriority = 2\n";

fn script(gate: &Path, prompts: &Path) -> Value {
    let hold = format!(
        "touch '{0}/started'; while [ ! -f '{0}/release' ] && [ -d '{0}' ] && kill -0 {owner} 2>/dev/null; do sleep 0.2; done",
        gate.display(), owner = std::process::id()
    );
    json!({"steps": {"explore": [explore_turn()], "develop": [
        [
            {"sh": TASK_SCRIPT_COMMIT},
            {"say": "working on the first half"},
            {"sh": hold}
        ],
        [
            {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {}", prompts.join("moved").display())},
            {"call": {"tool": "submit_change", "args": {"summary": "added hello.txt", "head": "$HEAD"}}}
        ]
    ]}})
}

fn dir(prefix: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in("/tmp")
        .unwrap()
}

/// A task whose develop session is live in a step host, on account `a`.
fn live(extra_daemon_toml: &str) -> (Scratch, Masond, tempfile::TempDir, tempfile::TempDir) {
    let gate = dir("pmrg");
    let prompts = dir("pmrp");
    let s = Scratch::new("test -f hello.txt", script(gate.path(), prompts.path()));
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    if !extra_daemon_toml.is_empty() {
        std::fs::write(s.config_dir.join("daemon.toml"), extra_daemon_toml).unwrap();
    }
    s.write_project("scratch", "test -f hello.txt", "");
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    s.mason_ok(&["task", "add", "Moved after a restart"]);
    s.wait_task(0, "developing", 60);
    wait_for("the session to be mid-turn", 60, || {
        gate.path().join("started").exists()
    });
    (s, m, gate, prompts)
}

fn kill9(m: &mut Masond) {
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(m.child.id() as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let _ = m.child.wait();
}

/// Hold `a` for an hour as a usage limit would, while the daemon is down.
fn limit_a(s: &Scratch) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let store = mason_store::Store::open(s.data_dir.join("store.db")).unwrap();
    store
        .put_account_hold(mason_store::AccountHold {
            account: "a".into(),
            kind: "limit".into(),
            why: "usage limit".into(),
            since_ms: now,
            until_ms: Some(now + 3_600_000),
            backoff_ms: 0,
            probe_ms: 0,
            by: "test".into(),
        })
        .unwrap();
}

fn moved_note(prompts: &Path) -> String {
    std::fs::read_to_string(prompts.join("moved")).unwrap_or_default()
}

#[test]
fn a_recovered_session_waiting_at_a_limit_can_be_moved() {
    // A long `move_after`: the owner moves it, not the daemon by itself.
    let (s, mut m, gate, prompts) = live("[llm]\nmove_after = \"2h\"\n");
    kill9(&mut m);
    limit_a(&s);
    let mut m2 = s.masond(&[], &[]);
    s.wait_daemon(&mut m2);
    // The recovered session waits at `a`'s limit; once that is recorded, the move is accepted.
    wait_for("the move to be accepted", 90, || {
        s.mason(&["task", "move", "0", "--to", "b"])
            .status
            .success()
    });
    s.wait_task(0, "landed", 120);
    let note = moved_note(prompts.path());
    assert!(
        note.contains("moved from account a to b") && note.contains("hello.txt"),
        "{note}"
    );
    drop(gate);
    drop(m2);
    kill_hosts(&s.data_dir);
}

#[test]
fn a_wait_survives_a_restart_and_move_after_moves_it() {
    let (s, mut m, gate, prompts) = live("[llm]\nmove_after = \"1s\"\n");
    kill9(&mut m);
    limit_a(&s);
    // A second restart while it waits: the wait is rebuilt from the hold each time.
    let mut m2 = s.masond(&[], &[]);
    s.wait_daemon(&mut m2);
    kill9(&mut m2);
    let mut m3 = s.masond(&[], &[]);
    s.wait_daemon(&mut m3);
    s.wait_task(0, "landed", 180);
    assert!(
        moved_note(prompts.path()).contains("moved from account a to b"),
        "{}",
        moved_note(prompts.path())
    );
    drop(gate);
    drop(m3);
    kill_hosts(&s.data_dir);
}

#[test]
fn a_task_that_cannot_be_moved_says_why() {
    let (s, mut m, gate, _prompts) = live("");
    // Its session is running, not waiting at a limit.
    let o = s.mason(&["task", "move", "0"]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout);
    assert!(
        err.contains("still running and cannot be handed off"),
        "{err}"
    );
    let o = s.mason(&["task", "move", "99"]);
    assert!(!o.status.success());
    std::fs::write(gate.path().join("release"), "").unwrap();
    let _ = m.child.kill();
    let _ = m.child.wait();
    kill_hosts(&s.data_dir);
}
