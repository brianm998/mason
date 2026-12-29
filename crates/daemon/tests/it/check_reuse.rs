// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: signals, permission bits or unix sockets. Windows coverage comes with the later port tasks.

//! An agent's `run_check` on a tree and command it was already answered for gets the earlier
//! result back and nothing runs, unless it asks for `fresh` (#2874).
//!
//! And a check that a later call ended or replaced: its run is stopped, and its end leaves the
//! newer check's state alone (#3994). The fixtures wait on marker files (bounded).

use crate::support;
use mason_core::checks::CheckPhase;
use mason_core::TrustSource;
use mason_daemon::hostedcheck::{release, run, CheckSpec};
use mason_daemon::livework::Kind;
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use support::*;

fn grant() -> mason_daemon::remote::Grant {
    mason_daemon::remote::Grant::attached()
}

fn spec(dir: &Path, cmd: &str, tree: &str, reuse: bool) -> CheckSpec {
    CheckSpec {
        id_prefix: "t0r1-check".into(),
        log_dir: dir.join("logs"),
        cmd: cmd.into(),
        build: None,
        cwd: dir.to_path_buf(),
        env: vec![],
        limit: Duration::from_secs(60),
        tree: tree.into(),
        stop: None,
        holds: Default::default(),
        label: String::new(),
        place: None,
        global: false,
        reuse_delivered: reuse,
    }
}

fn lines(p: &Path) -> usize {
    std::fs::read_to_string(p).map_or(0, |t| t.lines().count())
}

#[test]
fn a_repeated_call_is_answered_from_its_result() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let cmd = format!("echo x >> {}; echo done", marker.display());
    let sp = spec(work.path(), &cmd, "tree-a", true);
    let first = run(&d, &sp, &grant()).unwrap();
    assert!(first.passed && first.reused.is_none());
    let second = run(&d, &sp, &grant()).unwrap();
    assert!(second.passed);
    assert_eq!(second.reused.as_deref(), Some(first.id.as_str()));
    assert_eq!(lines(&marker), 1, "the command ran once");

    // Another tree runs.
    let other = run(&d, &spec(work.path(), &cmd, "tree-b", true), &grant()).unwrap();
    assert!(other.reused.is_none());
    assert_eq!(lines(&marker), 2);
}

#[test]
fn without_reuse_a_repeated_call_runs_again() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let cmd = format!("echo x >> {}; echo done", marker.display());
    let sp = spec(work.path(), &cmd, "tree-a", false);
    run(&d, &sp, &grant()).unwrap();
    let second = run(&d, &sp, &grant()).unwrap();
    assert!(second.reused.is_none());
    assert_eq!(lines(&marker), 2);
}

#[test]
fn a_released_run_is_not_reused() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let cmd = format!("echo x >> {}; echo done", marker.display());
    let sp = spec(work.path(), &cmd, "tree-a", true);
    let first = run(&d, &sp, &grant()).unwrap();
    release(&sp, &first.id);
    let second = run(&d, &sp, &grant()).unwrap();
    assert!(second.reused.is_none());
    assert_eq!(lines(&marker), 2);
}

#[test]
fn a_red_result_is_repeated_as_red() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let work = tempfile::tempdir().unwrap();
    let marker = work.path().join("ran");
    let cmd = format!("echo x >> {}; echo broken; exit 3", marker.display());
    let sp = spec(work.path(), &cmd, "tree-a", true);
    let first = run(&d, &sp, &grant()).unwrap();
    assert!(!first.passed);
    let second = run(&d, &sp, &grant()).unwrap();
    assert!(!second.passed);
    assert_eq!(second.reused.as_deref(), Some(first.id.as_str()));
    assert!(second.output.contains("broken"));
    assert_eq!(lines(&marker), 1);
}

const DEFINITION: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 2

[resource.test-suite]
count = 2

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["early", "unit"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.early]
command = "printf '1..1\\nok 1\\n'"
build = "sh build.sh @G@"
parser = "tap"
min_tests = 1
level = "unit"
uses = { test-suite = 1 }

[suite.unit]
command = "sh suite.sh @G@"
build = "true"
parser = "tap"
min_tests = 1
level = "unit"
uses = { test-suite = 1 }

[binding.unit]
when = ["development", "test_step"]

[impact]
"hello.txt" = ["early", "unit"]
"#;

/// The first run records itself, reports a failure and waits for `release`. A later one is
/// green, after `release-second` when `hold-second` is set.
const SUITE: &str = r#"#!/bin/sh
G=$1
n=$(( $(cat "$G/runs" 2>/dev/null || echo 0) + 1 )); echo $n > "$G/runs"
i=0
if [ $n = 1 ]; then
  echo $$ > "$G/first-pid"
  echo "test a::bad ... FAILED"
  while [ ! -f "$G/release" ] && [ $i -lt 6000 ]; do sleep 0.1; i=$((i+1)); done
  exit 1
fi
touch "$G/second-running"
while [ -f "$G/hold-second" ] && [ ! -f "$G/release-second" ] && [ $i -lt 1200 ]; do sleep 0.1; i=$((i+1)); done
printf '1..1\nok 1\n'
"#;

/// The build of the suite before it: the second one comes before the second check reaches the
/// first run's suite, which would cancel that run anyway. With `hold-second` it waits for
/// `release-build`; without, it says whether the first run is still alive.
const BUILD: &str = r#"#!/bin/sh
G=$1
n=$(( $(cat "$G/builds" 2>/dev/null || echo 0) + 1 )); echo $n > "$G/builds"
[ $n = 2 ] || exit 0
i=0
if [ -f "$G/hold-second" ]; then
  touch "$G/building"
  while [ ! -f "$G/release-build" ] && [ $i -lt 1200 ]; do sleep 0.1; i=$((i+1)); done
else
  p=$(cat "$G/first-pid")
  while kill -0 "$p" 2>/dev/null && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done
  if kill -0 "$p" 2>/dev/null; then echo alive > "$G/old"; else echo gone > "$G/old"; fi
  touch "$G/release"
fi
"#;

/// A task whose agent asks for a check, hears of its failure while it goes on, changes the tree
/// and asks again with `second` as the arguments.
fn two_checks(
    g: &Path,
    second: serde_json::Value,
) -> (Scratch, std::sync::Arc<mason_daemon::Daemon>) {
    let turns = json!([
        {"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "run_check", "args": {"name": "tests"}}},
        {"sh": "echo fixed >> hello.txt"},
        {"call": {"tool": "run_check", "args": second}},
        {"sh": "git -c user.name=t -c user.email=t@t commit -qam fix"},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [turns]}}));
    let def = DEFINITION.replace("@G@", &g.display().to_string());
    // The rig's 60 s check limit would end the first run by itself.
    let project = s.config_dir.join("projects/scratch.toml");
    let text = std::fs::read_to_string(&project).unwrap();
    std::fs::write(
        &project,
        text.replace("test_timeout_s = 60", "test_timeout_s = 900"),
    )
    .unwrap();
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("suite.sh", SUITE),
            ("build.sh", BUILD),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    file_task_as(&d, "Again", "Do it.", true, TrustSource::Owner, false);
    (s, d)
}

#[test]
fn a_check_ended_early_stops_its_remote_run() {
    let g = tempfile::tempdir().unwrap();
    let (_s, _d) = two_checks(g.path(), json!({"name": "tests"}));
    let old = g.path().join("old");
    wait_for("the second check's build to look", 240, || {
        std::fs::read_to_string(&old).is_ok_and(|t| !t.is_empty())
    });
    // The first run was stopped when its check ended, not when the new one reached its suite.
    assert_eq!(std::fs::read_to_string(&old).unwrap().trim(), "gone");
}

#[test]
fn an_ended_check_leaves_the_newer_checks_state_alone() {
    let g = tempfile::tempdir().unwrap();
    let mark = |name: &str| std::fs::write(g.path().join(name), "").unwrap();
    mark("hold-second");
    // Another scope: the first check is replaced and runs on beside the second.
    let (_s, d) = two_checks(g.path(), json!({"name": "tests", "changed": true}));
    wait_for("the second check to build", 240, || {
        g.path().join("building").exists()
    });
    let run = d
        .live
        .running()
        .iter()
        .find(|i| i.kind == Kind::Check)
        .expect("a check is running")
        .run;
    let check = |i: usize| d.progress_of(run).expect("progress").checks[i].clone();
    mark("release");
    wait_for("the first check to end", 120, || {
        !check(0).result.is_empty()
    });
    assert!(
        d.live.running().iter().any(|i| i.kind == Kind::Check),
        "the second check still counts as running"
    );
    mark("release-build");
    wait_for("the second check's suite", 120, || {
        g.path().join("second-running").exists()
    });
    assert_eq!(check(1).phase, CheckPhase::Running);
    mark("release-second");
}
