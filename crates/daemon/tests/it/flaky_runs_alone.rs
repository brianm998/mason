// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Task 5051 (decision 4786): a test that is flaky under load runs alone, after the parallel
//! pass, instead of being quarantined; landing files a task only for one that also fails alone.
//!
//! The suite runs the real scripts/test-shard.py over a stand-in `cargo` and test executable
//! that writes each command line down. No timing assertions.

use crate::support;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::landing_triage::{file_flaky, Named};
use mason_daemon::runs_alone;
use mason_daemon::Daemon;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use support::*;

const SUITE: &str = "cargo-workspace";
const PASSES: u32 = mason_daemon::autoquarantine::PROBATION_PASSES;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["cargo-workspace"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.cargo-workspace]
command = "sh test-shard.py.sh"
rerun = "sh test-shard.py.sh -- --exact {tests}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#;

const FAKE_CARGO: &str = r#"#!/usr/bin/env python3
import json, os
root = os.getcwd()
print(json.dumps({"reason": "compiler-artifact", "profile": {"test": True},
    "executable": os.path.join(root, "fake-exe"),
    "manifest_path": os.path.join(root, "Cargo.toml"),
    "package_id": "path+file:///x#pkg@0.1.0",
    "target": {"name": "pkg", "src_path": os.path.join(root, "src", "lib.rs"), "kind": ["lib"]}}))
"#;

/// Three tests; those named in the tree's `red.txt` fail however they are run.
const FAKE_EXE: &str = r#"#!/usr/bin/env python3
import os, sys
args = sys.argv[1:]
tests = ["t_busy", "t_one", "t_two"]
if args[:1] == ["--list"]:
    for t in tests:
        print(t + ": test")
    sys.exit(0)
with open("LOG", "a") as f:
    f.write(" ".join(args) + "\n")
red = open("red.txt").read().split() if os.path.exists("red.txt") else []
rc = 0
for n in [a for a in args if a in tests]:
    print("test %s ... %s" % (n, "FAILED" if n in red else "ok"))
    rc = rc or (1 if n in red else 0)
sys.exit(rc)
"#;

struct W {
    s: Scratch,
    d: Arc<Daemon>,
    pid: ProjectId,
    log: PathBuf,
}

fn scripts() -> String {
    format!("{}/../../scripts", env!("CARGO_MANIFEST_DIR"))
}

/// A project whose cargo suite is the stand-in; `edit` is what the task's agent does.
fn start(edit: &str) -> W {
    let change = json!([
        {"sh": format!("{edit} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [change]}}));
    let log = s.data_dir.parent().unwrap().join("runs");
    let run = format!(
        "unset MASON_TEST_ENGINE MASON_SHARD MASON_SHARDS MASON_PREBUILT MASON_EMIT_MANIFEST MASON_RUN_JSON\n\
         PATH=\"$PWD/bin:$PATH\" python3 -I '{}/test-shard.py' --run-json run.json --shard 1 -- cargo test --lib \"$@\"\n",
        scripts()
    );
    let exe = FAKE_EXE.replace("LOG", &log.display().to_string());
    for (path, body) in [
        (".mason/mason.toml", DEF),
        ("test-shard.py.sh", &run),
        ("run.json", "{}"),
        ("bin/cargo", FAKE_CARGO),
        ("fake-exe", &exe),
    ] {
        let file = s.repo.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, body).unwrap();
        if path.contains("cargo") || path == "fake-exe" {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    sh(&s.repo, &["add", "-A"]);
    sh(&s.repo, &["commit", "-q", "-m", "files"]);
    sh(&s.repo, &["push", "-q", "origin", "HEAD:main"]);
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    W { s, d, pid, log }
}

fn runs(w: &W) -> Vec<String> {
    std::fs::read_to_string(&w.log)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn listed(w: &W) -> Vec<String> {
    runs_alone::listed(&w.d.store, "scratch", SUITE)
}

fn list(w: &W, test: &str) {
    runs_alone::add(&w.d.store, "scratch", SUITE, test, now_ms());
}

fn task(w: &W) -> TaskId {
    file_task_as(
        &w.d,
        "Change",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    )
}

#[test]
fn a_test_flaky_in_three_tasks_and_green_alone_joins_the_runs_alone_list() {
    let w = start("echo hi > hello.txt");
    let names = vec!["t_busy".to_string()];
    w.d.store.note_passing(SUITE, &names, now_ms()).unwrap();
    for t in 1..=3 {
        assert!(listed(&w).is_empty(), "listed before the third task");
        w.d.store
            .record_flaky_in(SUITE, "t_busy", t, Some("scratch"), now_ms(), false)
            .unwrap();
        mason_daemon::autoquarantine::consider(&w.d, w.pid, SUITE, &names);
    }
    assert_eq!(listed(&w), names);
    assert!(w.d.store.quarantined(now_ms()).unwrap().is_empty());
    assert!(w.d.world().unwrap().tasks.is_empty());
    let shown = runs_alone::to_json(&w.d, "scratch");
    assert_eq!(shown[0]["test"], "t_busy");
    assert_eq!(shown[0]["sightings"], 3);
}

#[test]
fn a_suite_run_leaves_listed_tests_out_of_the_parallel_pass_and_runs_them_one_at_a_time() {
    let w = start("echo hi > hello.txt");
    list(&w, "t_busy");
    let t = task(&w);
    wait_for("the task to pass its test step", 180, || {
        matches!(state_of(&w.d, t), State::Landing | State::Landed)
    });
    let ran = runs(&w);
    assert_eq!(
        ran[..2],
        [
            "--exact t_one t_two".to_string(),
            "--exact t_busy --test-threads=1".to_string()
        ],
        "{ran:?}"
    );

    // The nextest engine does the same with filtersets.
    let out = std::process::Command::new("python3")
        .arg("-I")
        .arg(format!("{}/nextest-run.py", scripts()))
        .args([
            "--plan",
            "--run-json",
            "run.json",
            "--",
            "cargo",
            "test",
            "--lib",
        ])
        .env_remove("MASON_SHARD")
        .env_remove("MASON_SHARDS")
        .env_remove("MASON_PREBUILT")
        .env_remove("MASON_EMIT_MANIFEST")
        .env_remove("MASON_RUN_JSON")
        .env("MASON_SERIAL_TESTS", "t_busy")
        .current_dir(&w.s.repo)
        .output()
        .unwrap();
    let plan = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = plan.lines().collect();
    assert_eq!(lines.len(), 2, "{plan}");
    assert!(lines[0].contains("-E (not (test(=t_busy)))"), "{plan}");
    assert!(!lines[0].contains("--test-threads"), "{plan}");
    assert!(lines[1].contains("--test-threads 1"), "{plan}");
    assert!(lines[1].contains("-E (test(=t_busy))"), "{plan}");
}

#[test]
fn a_listed_test_that_fails_alone_still_fails_the_run() {
    let w = start("echo t_busy > red.txt");
    list(&w, "t_busy");
    let t = task(&w);
    wait_for("the red test step to send the task back", 180, || {
        steps_run(&w.d, t)
            .iter()
            .filter(|s| *s == "develop")
            .count()
            >= 2
    });
    assert!(
        runs(&w).contains(&"--exact t_busy --test-threads=1".to_string()),
        "{:?}",
        runs(&w)
    );
    assert_eq!(listed(&w), vec!["t_busy".to_string()]);
}

#[test]
fn a_first_landing_flake_that_passes_alone_files_no_task() {
    let w = start("echo hi > hello.txt");
    let flaky: Named = [(SUITE.to_string(), vec!["t_busy".to_string()])].into();
    let out = file_flaky(&w.d, w.pid, 1, &flaky);
    assert_eq!(out, vec![(SUITE.to_string(), "t_busy".to_string(), None)]);
    assert!(w.d.world().unwrap().tasks.is_empty());
    let rows = w.d.store.flaky_tasks_since(0).unwrap();
    assert!(
        rows.iter().any(|r| r.0 == SUITE && r.1 == "t_busy"),
        "{rows:?}"
    );
}

#[test]
fn twenty_parallel_passes_take_a_test_off_the_list() {
    let w = start("echo hi > hello.txt");
    list(&w, "t_busy");
    let passed = vec!["t_busy".to_string()];
    for _ in 0..PASSES - 1 {
        runs_alone::count_passes(&w.d.store, "scratch", SUITE, &passed);
    }
    assert_eq!(listed(&w), passed);
    // The nightly run: the test is in its parallel pass, and that pass is the twentieth.
    let head = sh(&w.s.repo, &["rev-parse", "HEAD"]).trim().to_string();
    mason_daemon::suites::run_whole(&w.d, w.pid, &[SUITE.into()], &head, true, &|| true).unwrap();
    assert_eq!(runs(&w), vec!["--exact t_busy t_one t_two".to_string()]);
    assert!(listed(&w).is_empty());
}

#[test]
fn the_weekly_review_names_the_five_most_sighted_tests() {
    let w = start("echo hi > hello.txt");
    let now = now_ms();
    for (i, test) in ["m::a", "m::b", "m::c", "d", "e", "f"].iter().enumerate() {
        for t in 0..(7 - i as u64) {
            w.d.store
                .record_flaky_in(SUITE, test, t + 1, Some("scratch"), now, false)
                .unwrap();
        }
    }
    let filed = runs_alone::weekly_review(&w.d, w.pid, "scratch", now).expect("a task");
    let task = w.d.world().unwrap().tasks[&filed].clone();
    assert_eq!(task.title, runs_alone::WEEKLY_TITLE);
    let body = &task.body;
    for name in ["`m::a`", "`m::b`", "`m::c`", "`d`", "`e`"] {
        assert!(body.contains(name), "{body}");
    }
    assert!(!body.contains("`f`"), "{body}");
    assert!(body.contains("3 of them are in module `m`"), "{body}");
    assert_eq!(
        runs_alone::weekly_review(&w.d, w.pid, "scratch", now + 1),
        None
    );
}
