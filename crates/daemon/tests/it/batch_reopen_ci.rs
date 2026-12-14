// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals and unix sockets.

//! #2616: a daemon killed after its batch's CI run finished green (`direct-ci`) reopens the batch
//! when it is started again; the batch lands on that run: no new CI dispatch, no suite run again,
//! and the batch note names the CI run it reused.

use crate::support;
use mason_store::Store;
use serde_json::{json, Value};
use std::os::unix::process::ExitStatusExt;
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
fn a_reopened_batch_lands_on_the_ci_run_that_finished_before_the_restart() {
    let s = Scratch::new("true", script());
    let extra = format!(
        "{}[ci]\nkind = \"command\"\ntrigger = \"echo $MASON_REF >> {}; echo $MASON_SHA\"\nstatus = \"echo green\"\npoll_s = 1\n",
        host_section(&s, false, false),
        s.root.path().join("triggers").display()
    );
    s.write_project("scratch", "true", &extra);
    // Every run of the suite is noted outside the repository.
    let runs = s.root.path().join("suite-runs");
    let checks = format!(
        "#!/bin/sh\necho run >> {}\necho \"1..1\"\necho \"ok 1 - integration\"\n",
        runs.display()
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (
                ".mason/landing.toml",
                "mode = \"direct-ci\"\nwindow = \"4s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
            ),
            ("checks.sh", &checks),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", "ci_finished")]);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60)
        && first.child.try_wait().ok().flatten().is_none()
        && !s.mason(&["status", "--json"]).status.success()
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    for t in ["one", "two"] {
        let _ = s.mason(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    let end = Instant::now() + Duration::from_secs(270);
    loop {
        if let Some(st) = first.child.try_wait().unwrap() {
            assert_eq!(
                st.signal(),
                Some(9),
                "exited with {st} instead of being killed"
            );
            break;
        }
        assert!(Instant::now() < end, "the injected crash never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
    let _first = first;
    let before = std::fs::read_to_string(&runs).map_or(0, |t| t.lines().count());
    assert!(before >= 1, "the suite ran before the crash");
    let mut second = s.masond(&[], &[]);
    let started = Instant::now();
    while !s.mason(&["status", "--json"]).status.success() {
        assert!(
            started.elapsed() < Duration::from_secs(240),
            "the restarted daemon never answered"
        );
        if let Some(st) = second.child.try_wait().unwrap() {
            panic!("the restarted daemon exited: {st}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let listed: Value = serde_json::from_str(&s.mason_ok(&["task", "list", "--json"])).unwrap();
    let have = listed["tasks"].as_array().map_or(0, Vec::len);
    for t in ["one", "two"].iter().skip(have) {
        s.mason_ok(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    let end = Instant::now() + Duration::from_secs(450);
    loop {
        let landed = (0..2).all(|i| {
            let v: Value = serde_json::from_slice(
                &s.mason(&["task", "show", &i.to_string(), "--json"]).stdout,
            )
            .unwrap_or(Value::Null);
            v["state"].as_str() == Some("landed")
        });
        if landed {
            break;
        }
        assert!(Instant::now() < end, "the tasks never landed");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(second);
    kill_hosts(&s.data_dir);
    let store = Store::open(s.data_dir.join("store.db")).unwrap();
    let batches = store.batches(None, 50).unwrap();
    assert!(
        !batches.iter().any(|b| b.phase == "abandoned"),
        "a batch was abandoned: {:?}",
        batches
            .iter()
            .map(|b| (b.id, &b.phase, &b.note))
            .collect::<Vec<_>>()
    );
    assert!(
        batches.iter().any(|b| b.phase == "landed"),
        "{:?}",
        batches.iter().map(|b| (b.id, &b.phase)).collect::<Vec<_>>()
    );
    // Every batch ran the suite once and dispatched CI once: the reopened one did so before the
    // kill and reused those results afterwards.
    let after = std::fs::read_to_string(&runs).map_or(0, |t| t.lines().count());
    let triggers =
        std::fs::read_to_string(s.root.path().join("triggers")).map_or(0, |t| t.lines().count());
    let landed = batches.iter().filter(|b| b.phase == "landed").count();
    assert_eq!(after, landed, "the suite ran again after the restart");
    assert_eq!(
        triggers, landed,
        "CI was dispatched again after the restart"
    );
    assert!(
        batches.iter().any(|b| b.note.contains("reusing CI run")),
        "{:?}",
        batches.iter().map(|b| (b.id, &b.note)).collect::<Vec<_>>()
    );
}

/// Two tasks that write the same file differently: they merge onto the base alone, and conflict
/// with each other in a batch, so one is deferred to the next batch.
fn conflicting() -> Value {
    json!({"steps": {"develop": [[
        {"sh": "echo \"$(basename \"$PWD\")\" > shared.txt; git add -A && git -c user.name=t -c user.email=t@t commit -qm \"work $(basename \"$PWD\")\""},
        {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
    ]]}})
}

#[test]
fn a_reopened_batch_reports_the_member_it_deferred_before_the_restart() {
    let s = Scratch::new("true", conflicting());
    let extra = host_section(&s, false, false);
    s.write_project("scratch", "true", &extra);
    // Every run of the suite is noted outside the repository.
    let runs = s.root.path().join("suite-runs");
    let checks = format!(
        "#!/bin/sh\necho run >> {}\necho \"1..1\"\necho \"ok 1 - integration\"\n",
        runs.display()
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            (
                ".mason/landing.toml",
                "mode = \"direct\"\nwindow = \"4s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n",
            ),
            ("checks.sh", &checks),
        ],
        "setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", "batch_verified")]);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60)
        && first.child.try_wait().ok().flatten().is_none()
        && !s.mason(&["status", "--json"]).status.success()
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    for t in ["one", "two"] {
        let _ = s.mason(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    let end = Instant::now() + Duration::from_secs(270);
    loop {
        if let Some(st) = first.child.try_wait().unwrap() {
            assert_eq!(
                st.signal(),
                Some(9),
                "exited with {st} instead of being killed"
            );
            break;
        }
        assert!(Instant::now() < end, "the injected crash never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
    let _first = first;
    let before = std::fs::read_to_string(&runs).map_or(0, |t| t.lines().count());
    assert!(before >= 1, "the suite ran before the crash");
    let mut second = s.masond(&[], &[]);
    let started = Instant::now();
    while !s.mason(&["status", "--json"]).status.success() {
        assert!(
            started.elapsed() < Duration::from_secs(240),
            "the restarted daemon never answered"
        );
        if let Some(st) = second.child.try_wait().unwrap() {
            panic!("the restarted daemon exited: {st}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let listed: Value = serde_json::from_str(&s.mason_ok(&["task", "list", "--json"])).unwrap();
    let have = listed["tasks"].as_array().map_or(0, Vec::len);
    for t in ["one", "two"].iter().skip(have) {
        s.mason_ok(&["task", "add", t, "--body", "Do it.", "--explored"]);
    }
    let end = Instant::now() + Duration::from_secs(450);
    loop {
        let landed = (0..2).any(|i| {
            let v: Value = serde_json::from_slice(
                &s.mason(&["task", "show", &i.to_string(), "--json"]).stdout,
            )
            .unwrap_or(Value::Null);
            v["state"].as_str() == Some("landed")
        });
        if landed {
            break;
        }
        assert!(Instant::now() < end, "the tasks never landed");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(second);
    kill_hosts(&s.data_dir);
    let store = Store::open(s.data_dir.join("store.db")).unwrap();
    let batches = store.batches(None, 50).unwrap();
    assert!(
        !batches.iter().any(|b| b.phase == "abandoned"),
        "a batch was abandoned: {:?}",
        batches
            .iter()
            .map(|b| (b.id, &b.phase, &b.note))
            .collect::<Vec<_>>()
    );
    assert!(
        batches.iter().any(|b| b.phase == "landed"),
        "{:?}",
        batches.iter().map(|b| (b.id, &b.phase)).collect::<Vec<_>>()
    );
    // The batch landed one of the two tasks that touch the same file and said what it held back
    // (the reopened batch restored it); the held-back task did not land in it.
    let notes: Vec<String> = batches.iter().map(|b| b.note.clone()).collect();
    assert!(
        notes
            .iter()
            .any(|n| n.contains("deferred to the next batch: #")),
        "{notes:?}"
    );
}
