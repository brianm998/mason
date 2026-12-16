// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals and unix sockets.

//! #2033: a daemon killed while a batch had verified its union (first verification) goes on with
//! the same batch when it is started again: the batch is not abandoned, its tasks land in it,
//! and the suites are not run a second time.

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
fn a_batch_killed_after_its_first_verification_is_reopened_and_not_verified_again() {
    let s = Scratch::new("true", script());
    let extra = format!(
        "{}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"echo green\"\npoll_s = 1\n",
        host_section(&s, false, false)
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
    // Every batch ran the suite once: the reopened one did so before the kill and reused that
    // result afterwards.
    let after = std::fs::read_to_string(&runs).map_or(0, |t| t.lines().count());
    let landed = batches.iter().filter(|b| b.phase == "landed").count();
    assert_eq!(after, landed, "the suite ran again after the restart");
    // #2657: the step the killed daemon left open ended as interrupted, and the reopened batch
    // entered it again before it went on to land.
    let reopened = batches
        .iter()
        .filter(|b| b.phase == "landed")
        .find_map(|b| {
            let steps = store.batch_steps(b.id).unwrap();
            let i = steps.iter().position(|s| s.outcome == "interrupted")?;
            Some((b.id, steps, i))
        })
        .expect("a landed batch has an interrupted step");
    let (_, steps, i) = reopened;
    assert_eq!(steps[i + 1].step, steps[i].step, "{steps:?}");
    let last = steps.last().unwrap();
    assert_eq!(
        (last.step.as_str(), last.outcome.as_str()),
        ("ended", "landed")
    );
}
