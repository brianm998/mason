// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals and unix sockets.

//! #2089: a daemon killed in the middle of the split of a red batch goes on with the same batch
//! when it is started again: the batch is not abandoned, no subset that had a verdict runs
//! again, and the culprit goes back while the other task lands, as without the restart.
//! #3898: the same when the green task had already landed early: it is not waited for.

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

fn script(first: &std::path::Path) -> Value {
    // The first task to run makes the suite red; the second adds a file of its own. `mkdir` is the
    // atomic claim: two tasks developed at once must not both find the marker missing.
    let sh = format!(
        "if mkdir {f} 2>/dev/null; then echo bad > red.txt; else echo ok > file-$(basename \"$PWD\").txt; fi; git add -A && git -c user.name=t -c user.email=t@t commit -qm \"work $(basename \"$PWD\")\"",
        f = first.display()
    );
    json!({"steps": {"develop": [[
        {"sh": sh},
        {"call": {"tool": "submit_change", "args": {"summary": "done", "head": "$HEAD"}}}
    ]]}})
}

fn state_of(s: &Scratch, id: u64) -> Value {
    serde_json::from_slice(&s.mason(&["task", "show", &id.to_string(), "--json"]).stdout)
        .unwrap_or(Value::Null)
}

/// A scratch project whose red batch of two is running in a daemon killed at `crash` and then
/// started again. The returned values keep the world and the second daemon alive.
fn killed_and_restarted(crash: &str) -> (tempfile::TempDir, Scratch, Masond) {
    let marker = tempfile::Builder::new()
        .prefix("mason-2089-")
        .tempdir()
        .unwrap();
    let s = Scratch::new("true", script(&marker.path().join("first")));
    let extra = format!(
        "{}[ci]\nkind = \"command\"\ntrigger = \"true\"\nstatus = \"echo green\"\npoll_s = 1\n",
        host_section(&s, false, false)
    );
    s.write_project("scratch", "true", &extra);
    // Every run of the suite notes which task files its tree held.
    let runs = s.root.path().join("suite-runs");
    let checks = format!(
        "#!/bin/sh\nls file-*.txt red.txt 2>/dev/null | tr '\\n' ' ' >> {r}\necho >> {r}\necho \"1..1\"\nif [ -e red.txt ]; then echo \"not ok 1 - integration\"; exit 1; fi\necho \"ok 1 - integration\"\n",
        r = runs.display()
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
    let mut first = s.masond(&[], &[("MASON_CRASH_AT", crash)]);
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
    (marker, s, second)
}

#[test]
fn a_red_batch_killed_mid_split_is_reopened_and_no_subset_with_a_verdict_runs_again() {
    let (_marker, s, second) = killed_and_restarted("batch_split_verdict@1");
    // The red task goes back to development; the other lands.
    let end = Instant::now() + Duration::from_secs(450);
    loop {
        let states: Vec<Option<String>> = (0..2)
            .map(|i| state_of(&s, i)["state"].as_str().map(String::from))
            .collect();
        // A task can land early while the batch is still searching for the red, so wait for
        // the batch itself to finish.
        if states.iter().any(|x| x.as_deref() == Some("landed"))
            && Store::open(s.data_dir.join("store.db"))
                .unwrap()
                .batches(None, 50)
                .unwrap()
                .iter()
                .any(|b| b.phase == "landed")
        {
            break;
        }
        if states.iter().all(|x| x.as_deref() == Some("failed")) {
            let b = Store::open(s.data_dir.join("store.db"))
                .unwrap()
                .batches(None, 50)
                .unwrap();
            let why: Vec<_> = b
                .iter()
                .map(|b| (b.id, &b.phase, b.round, &b.note))
                .collect();
            let t: Vec<Value> = (0..2).map(|i| state_of(&s, i)).collect();
            panic!("both failed: {why:?} {t:?}");
        }
        assert!(Instant::now() < end, "nothing landed: {states:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(second);
    kill_hosts(&s.data_dir);
    let store = Store::open(s.data_dir.join("store.db")).unwrap();
    let batches = store.batches(None, 50).unwrap();
    let note_of = || {
        batches
            .iter()
            .map(|b| (b.id, &b.phase, &b.note))
            .collect::<Vec<_>>()
    };
    assert!(
        !batches
            .iter()
            .any(|b| b.note.contains("could not be reopened")
                || b.note.contains("only a batch verifying")),
        "a batch was abandoned: {:?}",
        note_of()
    );
    // The same batch finished the work: a batch abandoned and formed again would be a second one.
    assert_eq!(batches.len(), 1, "{:?}", note_of());
    assert!(batches[0].phase == "landed", "{:?}", note_of());
    // No subset that had a verdict before the restart was run again: of the split's rows, a
    // subset has at most one that came from a real run (the others reuse a kept result).
    let rows = store.batch_splits(batches[0].id).unwrap();
    assert!(!rows.is_empty(), "the split left no rows");
    let mut seen: Vec<(u64, Vec<u64>)> = vec![];
    for r in rows.iter().filter(|r| r.why.contains("(run")) {
        let k = (r.round, r.tasks.clone());
        assert!(!seen.contains(&k), "a subset ran twice: {rows:?}");
        seen.push(k);
    }
}

#[test]
fn a_red_batch_that_landed_a_half_early_is_reopened_for_the_rest() {
    let (_marker, s, second) = killed_and_restarted("batch_landed_early@1");
    let open = || Store::open(s.data_dir.join("store.db")).unwrap();
    // The batch that was killed, and what it had landed by then.
    let first = |store: &Store| {
        let all = store.batches(None, 50).unwrap();
        all.into_iter().min_by_key(|b| b.id).unwrap()
    };
    let end = Instant::now() + Duration::from_secs(450);
    let b = loop {
        let b = first(&open());
        if b.finished_at.is_some() {
            break b;
        }
        assert!(Instant::now() < end, "the batch never ended: {b:?}");
        std::thread::sleep(Duration::from_millis(100));
    };
    drop(second);
    kill_hosts(&s.data_dir);
    assert_eq!(b.phase, "landed", "{b:?}");
    assert!(b.note.contains("reopened after a restart"), "{b:?}");
    assert!(b.note.contains("landed early"), "{b:?}");
    assert!(!b.note.contains("did not rejoin"), "{b:?}");
    let landed: Vec<&str> = b.landed.split(',').filter(|x| !x.is_empty()).collect();
    let parked: Vec<&str> = b.parked.split(',').filter(|x| !x.is_empty()).collect();
    assert_eq!((landed.len(), parked.len()), (1, 1), "{b:?}");
    assert_ne!(landed, parked, "{b:?}");
    // The landed task is on the base exactly once.
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let added = sh(
        &s.repo,
        &[
            "log",
            "--no-merges",
            "--full-history",
            "--format=%H",
            "origin/main",
            "--",
            "file-*.txt",
        ],
    );
    assert_eq!(added.lines().count(), 1, "{added}");
}
