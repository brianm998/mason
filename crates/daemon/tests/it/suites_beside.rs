// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2893: the light suites of a test step (`fmt`, `clippy`) start beside `cargo-workspace`, not
//! after it. `cargo-workspace` here waits for a file that only `fmt` creates, so run one after the
//! other it never ends. No stopwatch: each wait is `wait_for`'s own hang limit.

use crate::support;
use mason_core::*;
use serde_json::json;
use std::time::Duration;
use support::*;

const HEAD: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 2

[resource.test-suite]
count = 3

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["cargo-workspace", "fmt"]
next = "land"

[step.land]
type = "landing"
category = "landing"

[binding.unit]
when = ["development", "test_step"]

[impact]
"hello.txt" = ["cargo-workspace", "fmt"]
"#;

fn suites(cargo: &str, fmt: &str, g: &str) -> String {
    let owner = std::process::id().to_string();
    let cargo = cargo.replace("GATE", g).replace("OWNER", &owner);
    let fmt = fmt.replace("GATE", g).replace("OWNER", &owner);
    format!(
        r#"{HEAD}
[suite.cargo-workspace]
build = "true"
command = '''{cargo}'''
parser = "tap"
min_tests = 1
level = "unit"
uses = {{ test-suite = 1 }}

[suite.fmt]
command = '''{fmt}'''
parser = "tap"
min_tests = 1
level = "unit"
uses = {{}}
"#
    )
}

const WAITS_FOR_FMT: &str = "while [ ! -e GATE/fmt.started ] && [ -d GATE ] && kill -0 OWNER 2>/dev/null; do sleep 0.1; done; \
     if [ -e GATE/fmt.started ]; then touch GATE/cargo.ended; echo 1..1; echo 'ok 1 - cargo'; \
     else echo 1..1; echo 'not ok 1 - cargo'; exit 1; fi";
const FMT_GREEN: &str = "touch GATE/fmt.started; echo 1..1; echo 'ok 1 - fmt'";
// Red only on the change (it adds `hello.txt`), so the base-red gate does not excuse it.
const FMT_RED: &str = "touch GATE/fmt.started; echo 1..1; \
     if [ -e hello.txt ]; then echo 'not ok 1 - fmt'; exit 1; else echo 'ok 1 - fmt'; fi";

fn start(def: &str) -> (Scratch, std::sync::Arc<mason_daemon::Daemon>, TaskId) {
    let turn = json!([
        {"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [turn]}}));
    s.push_files(&[(".mason/mason.toml", def)], "project setup");
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(&d, "Beside", "Do it.", true, TrustSource::Owner, false);
    (s, d, t)
}

#[test]
fn a_quick_suite_runs_beside_the_cargo_suite_with_one_test_slot() {
    let g = tempfile::tempdir().unwrap();
    let gate = g.path().display().to_string();
    let def = suites(WAITS_FOR_FMT, FMT_GREEN, &gate).replace(
        "[resource.test-suite]\ncount = 3",
        "[resource.test-suite]\ncount = 1",
    );
    assert!(def.contains("[resource.test-suite]\ncount = 1"));
    let (_s, d, t) = start(&def);
    wait_state(&d, t, State::Landed, 240);
    assert!(g.path().join("cargo.ended").exists());
}

fn failure(d: &std::sync::Arc<mason_daemon::Daemon>, t: TaskId) -> String {
    d.world().unwrap().tasks[&t]
        .failure
        .clone()
        .unwrap_or_default()
}

#[test]
fn fmt_runs_beside_cargo_workspace_and_the_step_is_green_with_both() {
    let g = tempfile::tempdir().unwrap();
    let gate = g.path().display().to_string();
    let (_s, d, t) = start(&suites(WAITS_FOR_FMT, FMT_GREEN, &gate));
    wait_state(&d, t, State::Landed, 240);
    assert!(g.path().join("fmt.started").exists());
    assert!(g.path().join("cargo.ended").exists());
}

#[test]
fn a_red_fmt_beside_cargo_workspace_makes_the_step_red_and_cargo_workspace_is_still_recorded() {
    let g = tempfile::tempdir().unwrap();
    let gate = g.path().display().to_string();
    let (_s, d, t) = start(&suites(WAITS_FOR_FMT, FMT_RED, &gate));
    wait_state(&d, t, State::Failed, 240);
    let why = failure(&d, t);
    assert!(why.contains("fmt"), "{why}");
    assert!(g.path().join("cargo.ended").exists());
}

#[test]
fn a_cargo_workspace_that_ends_red_stops_a_gated_fmt_and_the_step_ends() {
    let g = tempfile::tempdir().unwrap();
    let gate = g.path().display().to_string();
    let fmt = "touch GATE/fmt.started; while [ ! -e GATE/never ] && [ -d GATE ] && kill -0 OWNER 2>/dev/null; do sleep 0.1; done; \
               echo 1..1; echo 'ok 1 - fmt'";
    let cargo = "echo 1..1; \
                 if [ -e hello.txt ]; then echo 'not ok 1 - cargo'; exit 1; else echo 'ok 1 - cargo'; fi";
    let (_s, d, t) = start(&suites(cargo, fmt, &gate));
    wait_state(&d, t, State::Failed, 240);
    let why = failure(&d, t);
    assert!(why.contains("cargo-workspace"), "{why}");
    assert!(!g.path().join("never").exists());
}
