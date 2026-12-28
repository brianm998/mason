// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the rerun kills its step host with a signal.

//! Decision 3689: a rerun that cannot run keeps the names of the tests that failed, is tried
//! once more on the host of the first run, and the same names in two rounds go to develop. The
//! rerun here cannot run because it kills its own step host, which is lost twice in a row.
//! Every claim is read from the call log and the store, never from a clock.

use crate::support;
use mason_core::{State, TaskId, TrustSource};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const RED: &str = "known::red";
/// Every rerun is lost. The number is read by the shell, so it stays small.
const ALWAYS: usize = 1000;

fn def() -> String {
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
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
rerun = "sh rerun.sh $PPID {tests}"
parser = "tap"
min_tests = 1
level = "unit"
"#
    .into()
}

/// The kill waits a moment so the host is up: one that dies before is not "lost" and is not
/// started again, which would change how many reruns are counted. No time is asserted.
///
/// A task whose change makes `known::red` fail. The first `lost` reruns in the change's tree
/// kill their step host; a later one fails. At the base the test passes.
fn world(
    lost: usize,
    retries: Vec<Duration>,
) -> (Scratch, Arc<mason_daemon::Daemon>, TaskId, PathBuf) {
    let commit = serde_json::json!([
        {"sh": "echo x > u.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm u"},
        {"call": {"tool": "submit_change", "args": {"summary": "u", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new(
        "false",
        serde_json::json!({"steps": {"develop": [commit.clone(), commit]}}),
    );
    let log = s.root.path().join("calls");
    let red =
        format!("echo '1..2'\necho 'ok 1 - other::stable'\necho 'not ok 2 - {RED}'\nexit 1\n");
    let first = format!("#!/bin/sh\necho first >> '{}'\n{red}", log.display());
    let rerun = format!(
        "#!/bin/sh\nif [ ! -f u.txt ]; then echo '1..1'; echo 'ok 1 - {RED}'; exit 0; fi\n\
         echo rerun >> '{log}'\n\
         if [ \"$(grep -c rerun '{log}')\" -le {lost} ]; then sleep 2; kill -9 \"$1\"; exit 1; fi\n{red}",
        log = log.display()
    );
    s.push_files(
        &[
            (".mason/mason.toml", &def()),
            ("checks.sh", &first),
            ("rerun.sh", &rerun),
        ],
        "project setup",
    );
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.auto_retry_delays = retries;
    });
    let t = file_task_as(
        &d,
        "Add u",
        "Create u.txt.",
        true,
        TrustSource::Owner,
        false,
    );
    (s, d, t, log)
}

fn calls(log: &Path, kind: &str) -> usize {
    std::fs::read_to_string(log).map_or(0, |t| t.lines().filter(|l| *l == kind).count())
}

/// How many develop steps the task has had.
fn developed(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> usize {
    let w = d.world().unwrap();
    w.step_runs
        .values()
        .filter(|r| r.task == t && r.name == "develop")
        .count()
}

#[test]
fn a_rerun_that_cannot_run_keeps_the_failing_names() {
    let (_s, d, t, log) = world(ALWAYS, vec![]);
    wait_for_reporting(
        "a failed task",
        120,
        || state_of(&d, t) == State::Failed,
        || describe_task(&d, t),
    );
    let failure = d.world().unwrap().tasks[&t].failure.clone().unwrap();
    assert!(
        failure.contains("no result (infrastructure)")
            && failure.contains(RED)
            && failure.contains("first run's log")
            && failure.contains("again on this Mac"),
        "{failure}"
    );
    let path = failure
        .split("first run's log: ")
        .nth(1)
        .and_then(|r| r.split("): ").next())
        .unwrap();
    let first = std::fs::read_to_string(path).unwrap();
    assert!(first.contains(RED), "{first}");
    // The rerun and its try on the first run's host, each lost twice.
    assert_eq!(calls(&log, "rerun"), 4);
    assert_eq!(developed(&d, t), 1, "not charged to the change");
}

#[test]
fn the_same_names_in_two_rounds_go_to_develop() {
    let (_s, d, t, log) = world(ALWAYS, vec![Duration::from_millis(100)]);
    wait_for_reporting(
        "a second develop step",
        120,
        || developed(&d, t) >= 2,
        || describe_task(&d, t),
    );
    assert!(calls(&log, "first") >= 2, "it took two rounds");
    assert_ne!(state_of(&d, t), State::Landed, "never green");
}

#[test]
fn a_rerun_that_runs_on_the_first_host_is_judged() {
    // Only the first rerun (lost twice) cannot run: the try on the first host answers.
    let (_s, d, t, log) = world(2, vec![]);
    wait_for_reporting(
        "a second develop step",
        120,
        || developed(&d, t) >= 2,
        || describe_task(&d, t),
    );
    assert_eq!(calls(&log, "first"), 1, "one round was enough");
}
