// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #4118 (decision 3834): a task's test step whose run is cut off at its limit, with no failure
//! of the task's own, runs what did not finish once. A second cut-off is no result, not a red
//! round; a failure of the task's own stays red.
//!
//! The suite is a stand-in for `cargo test --workspace` over three crates (every library, then
//! every doc test, as cargo does); files in the tree make a library block or fail. The limit is
//! a few seconds. Nothing here asserts how long anything took.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use support::*;

/// `hang-b.always`: block in the library of `b`, naming `b::slow`; `hang-b.once`: the same, the
/// first time only (a marker outside the tree); `fail-a`: the library of `a` fails `a::bad`,
/// here and when that test is run alone.
const RUN: &str = r##"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
if [ "$1" = rerun ]; then
  shift
  rc=0
  for t in "$@"; do
    if [ -e fail-a ] && [ "$t" = a::bad ]; then echo "test $t ... FAILED"; rc=1
    else echo "test $t ... ok"; fi
  done
  exit $rc
fi
libs=""; docs=""; cur=""; prev=""
if [ "$1" = whole ]; then libs="a b c"; docs="a b c"; fi
for w in "$@"; do
  if [ "$prev" = "-p" ]; then cur="$w"; fi
  case "$w" in
    --lib) libs="$libs $cur" ;;
    --doc) docs="$docs $cur" ;;
  esac
  prev="$w"
done
rc=0
for c in $libs; do
  echo "     Running unittests crates/$c/src/lib.rs (target/debug/deps/$c-0123456789abcdef)"
  echo "running 1 test"
  if [ "$c" = b ] && { [ -e hang-b.always ] || { [ -e hang-b.once ] && [ ! -e "$log.hung" ]; }; }; then
    touch "$log.hung"
    echo "test b::slow has been running for over 60 seconds"
    exec sleep 600
  fi
  if [ "$c" = a ] && [ -e fail-a ]; then
    echo "test a::bad ... FAILED"
    echo
    echo "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured"
    rc=1
  else
    echo "test $c::fast ... ok"
    echo
    echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured"
  fi
  echo
done
for c in $docs; do
  echo "   Doc-tests $c"
  echo "running 0 tests"
  echo
  echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured"
  echo
done
exit $rc
"##;

fn definition(log: &Path) -> String {
    format!(
        r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["cargo"]
on_red = "develop"
max_rounds = 3
next = "land"
uses = {{ compile = 1 }}

[step.land]
type = "landing"
category = "landing"

[suite.cargo]
command = "sh run.sh {log} whole"
dev_command = "sh run.sh {log} {{tests_for_change}}"
rerun = "sh run.sh {log} rerun {{tests}}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
timeout = "5s"
"#,
        log = log.display()
    )
}

struct Fx {
    _s: Scratch,
    d: Arc<Daemon>,
    t: TaskId,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

impl Fx {
    fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Why the test step failed, once it has.
    fn step_failure(&self) -> (String, Option<FailCause>) {
        let mut got = None;
        wait_for("the test step to fail", 240, || {
            got = self
                .d
                .store
                .read_since(0, 100_000)
                .unwrap()
                .iter()
                .find_map(|e| match &e.event.kind {
                    EventKind::StepFailed {
                        task,
                        reason,
                        cause,
                        ..
                    } if *task == self.t => Some((reason.clone(), *cause)),
                    _ => None,
                });
            got.is_some()
        });
        got.unwrap()
    }

    fn sent_back(&self) -> Option<String> {
        self.d
            .store
            .read_since(0, 100_000)
            .unwrap()
            .iter()
            .find_map(|e| match &e.event.kind {
                EventKind::SentBack { task, reason, .. } if *task == self.t => Some(reason.clone()),
                _ => None,
            })
    }
}

/// A task whose change adds `files` to a workspace of three crates.
fn start(files: &[&str]) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let change = format!(
        "touch {} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change",
        files.join(" ")
    );
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [[
            {"sh": change},
            {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
        ]]}}),
    );
    let def = definition(&log);
    let mut all: Vec<(String, String)> = vec![
        (".mason/mason.toml".into(), def),
        ("run.sh".into(), RUN.into()),
        (
            "Cargo.toml".into(),
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n".into(),
        ),
    ];
    for n in ["a", "b", "c"] {
        all.push((
            format!("crates/{n}/Cargo.toml"),
            format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ));
        all.push((format!("crates/{n}/src/lib.rs"), String::new()));
    }
    let refs: Vec<(&str, &str)> = all.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    s.push_files(&refs, "project setup");
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(&d, "Cut off", "Do it.", true, TrustSource::Owner, false);
    Fx {
        _s: s,
        d,
        t,
        log,
        _dir: dir,
    }
}

#[test]
fn a_cut_off_run_reruns_only_the_unfinished_executables() {
    let fx = start(&["hang-b.once"]);
    wait_state(&fx.d, fx.t, State::Landed, 240);
    let runs = fx.runs();
    assert_eq!(runs[0], "whole", "{runs:?}");
    // The library of `a` finished in the cut-off run and is not run again; the rest is.
    let rerun = &runs[1..];
    assert!(!rerun.iter().any(|r| r == "-p a --lib"), "{runs:?}");
    for left in ["-p a --doc", "-p b --lib", "-p c --lib", "-p c --doc"] {
        assert!(rerun.iter().any(|r| r == left), "{left}: {runs:?}");
    }
    assert!(fx.sent_back().is_none(), "{:?}", fx.sent_back());
}

#[test]
fn a_cut_off_with_no_failure_of_the_task_uses_no_round() {
    let fx = start(&["hang-b.always"]);
    let (reason, cause) = fx.step_failure();
    assert_eq!(cause, Some(FailCause::CheckNoResult), "{reason}");
    assert!(reason.contains("no result, not a red round"), "{reason}");
    assert!(fx.sent_back().is_none(), "{:?}", fx.sent_back());
}

#[test]
fn a_second_cut_off_on_the_same_tree_stops_and_says_so() {
    let fx = start(&["hang-b.always"]);
    let (reason, _) = fx.step_failure();
    assert!(reason.contains("twice on this tree"), "{reason}");
    assert!(reason.contains("ran on this Mac"), "{reason}");
    assert!(
        reason.contains("running at both stops: b::slow"),
        "{reason}"
    );
    // The first run, and one rerun of what was left.
    let runs = fx.runs();
    assert_eq!(runs.iter().filter(|r| *r == "whole").count(), 1, "{runs:?}");
    assert_eq!(
        runs.iter().filter(|r| *r == "-p b --lib").count(),
        1,
        "{runs:?}"
    );
}

#[test]
fn a_real_failure_in_a_cut_off_run_stays_red() {
    let fx = start(&["fail-a", "hang-b.always"]);
    let mut why = None;
    wait_for("the task to go back to develop", 240, || {
        why = fx.sent_back();
        why.is_some()
    });
    let runs = fx.runs();
    assert!(
        !runs.iter().any(|r| r.starts_with("-p ")),
        "a red of the task's own is not rerun as unfinished: {runs:?}"
    );
}
