// SPDX-License-Identifier: GPL-3.0-or-later

//! #2042: a narrowed run that executes no tests (the pick was a class with no test methods) runs
//! the suite whole once instead of going red as vacuous; a whole run that executes none stays red.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const CHECKS: &str = r#"#!/bin/sh
[ -f skip.flag ] && { echo "1..0"; exit 0; }
echo "1..4"
echo "ok 1 - alpha"
echo "ok 2 - beta"
echo "ok 3 - gamma"
echo "ok 4 - delta"
exit 0
"#;

const DEFINITION: &str = r#"schema = 1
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
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
narrow_command = "echo 1..0 # {tests}"
narrow_tests = "tests/*_test.sh"
narrow_root = "tests/"
"#;

fn commit(cmd: &str, msg: &str) -> Value {
    json!([
        {"sh": format!("{cmd} && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{msg}'")},
        {"call": {"tool": "submit_change", "args": {"summary": msg, "head": "$HEAD"}}}
    ])
}

fn world(turns: Vec<Value>) -> Scratch {
    let s = Scratch::new("false", json!({"steps": {"develop": turns}}));
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            ("checks.sh", CHECKS),
            ("tests/a_test.sh", "# a\n"),
            ("tests/b_test.sh", "# b\n"),
            ("tests/c_test.sh", "# c\n"),
        ],
        "project setup",
    );
    s
}

fn start(s: &Scratch) -> Arc<mason_daemon::Daemon> {
    s.start_with(|c| c.env_retry = Duration::from_millis(200))
}

fn notes(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> String {
    std::fs::read_to_string(d.task_dir(t).join("test-notes.txt")).unwrap_or_default()
}

#[test]
fn a_narrowed_run_that_executes_no_tests_runs_the_suite_whole_and_is_green() {
    let s = world(vec![commit(
        "echo '# a2' >> tests/a_test.sh",
        "edit a test",
    )]);
    let d = start(&s);
    let t = file_task_as(
        &d,
        "Narrowed, vacuous",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(steps_run(&d, t), vec!["develop", "test", "land"]);
    let n = notes(&d, t);
    assert!(
        n.contains("the narrowed filters matched no tests") && n.contains("ran checks whole"),
        "{n}"
    );
}

#[test]
fn a_whole_run_that_executes_no_tests_is_still_red() {
    let s = world(vec![
        commit(
            "echo '# a2' >> tests/a_test.sh && echo x > skip.flag",
            "edit a test, suite runs nothing",
        ),
        commit("git rm -q skip.flag", "make the suite run"),
    ]);
    let d = start(&s);
    let t = file_task_as(
        &d,
        "Whole, vacuous",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(
        steps_run(&d, t),
        vec!["develop", "test", "develop", "test", "land"]
    );
}
