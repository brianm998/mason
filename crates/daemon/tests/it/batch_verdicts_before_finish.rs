// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals and unix sockets.

//! #2597: a landing batch is recorded finished only after every member has its verdict, so a
//! takeover that waits for unfinished batches never restarts the daemon between the push and the
//! verdicts. The batch is held (a gate file) just before its final row.

use crate::support;
use mason_store::Store;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use support::lw::host_section;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 2

[suite.integration]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

fn script() -> Value {
    json!({"steps": {"develop": [[
        {"sh": "echo ok > file-$(basename \"$PWD\").txt; git add -A && git -c user.name=t -c user.email=t@t commit -qm \"work $(basename \"$PWD\")\""},
        {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
    ]]}})
}

#[test]
fn a_batch_is_unfinished_until_its_tasks_have_their_verdicts() {
    let s = Scratch::new("true", script());
    s.write_project("scratch", "true", &host_section(&s, false, false));
    let checks = "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - integration\"\n";
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (
                ".mason/landing.toml",
                "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
            ),
            ("checks.sh", checks),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let gate = s.root.path().join("hold-before-finish");
    std::fs::write(&gate, "x").unwrap();
    let d = s.masond(
        &[],
        &[("MASON_TEST_HOLD_BEFORE_FINISH", gate.to_str().unwrap())],
    );
    let up_end = Instant::now() + Duration::from_secs(240);
    while !s.mason(&["status", "--json"]).status.success() {
        assert!(Instant::now() < up_end, "no answer");
        std::thread::sleep(Duration::from_millis(50));
    }
    s.mason_ok(&["task", "add", "one", "--body", "Do it.", "--explored"]);
    let state = || -> Option<String> {
        let v: Value =
            serde_json::from_slice(&s.mason(&["task", "show", "0", "--json"]).stdout).ok()?;
        v["state"].as_str().map(String::from)
    };
    let store = Store::open(s.data_dir.join("store.db")).unwrap();
    // The task gets its verdict while the batch is still unfinished.
    let end = Instant::now() + Duration::from_secs(450);
    while state().as_deref() != Some("landed") {
        assert!(Instant::now() < end, "the task never landed");
        std::thread::sleep(Duration::from_millis(100));
    }
    let rows = store.batches(None, 50).unwrap();
    let b = rows
        .iter()
        .find(|b| b.phase == "landed")
        .expect("a landed batch");
    assert!(
        b.finished_at.is_none(),
        "the batch reads finished before its final row was released"
    );
    // Released: the batch finishes, and its task is still landed.
    std::fs::remove_file(&gate).unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let rows = store.batches(None, 50).unwrap();
        if rows
            .iter()
            .any(|b| b.phase == "landed" && b.finished_at.is_some())
        {
            break;
        }
        assert!(Instant::now() < end, "the batch never finished");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(state().as_deref(), Some("landed"));
    drop(d);
    kill_hosts(&s.data_dir);
}
