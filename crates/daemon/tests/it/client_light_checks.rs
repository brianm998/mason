// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2237: client changes get the `build` check and the submit gate's build. A suite whose `check`
//! is `build`, routed from `clients/swift/**`, runs for `run_check build` on a change there and
//! nothing else does; the submit gate runs it too; a crates-only change runs neither client check.
//! The commands are fixtures that record their name in a file, never a clock.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 2

[resource.test-suite]
count = 2

[step.develop]
type = "agent"
category = "developing"
submit_gate = true
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["full"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.full]
command = "echo RAN-FULL >> $EV; echo 'test full ... ok'"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"

[suite.swift-build]
check = "build"
command = "echo RAN-SWIFT-BUILD >> $EV; echo 'test swift_build ... ok'"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "check"

[suite.cargo-build]
check = "build"
command = "echo RAN-CARGO-BUILD >> $EV; echo 'test cargo_build ... ok'"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "check"

[binding.unit]
when = ["development", "test_step"]

[impact]
"crates/**" = ["full", "cargo-build"]
"clients/swift/**" = ["full", "swift-build"]
"#;

const COMMIT: &str = "git add -A && git -c user.name=t -c user.email=t@t commit -qm change";

/// The lines the fixtures recorded, after a develop step made `edit`, called `run_check` once per
/// name in `names` and submitted.
fn run(edit: &str, names: &[&str]) -> Vec<String> {
    let ev = tempfile::NamedTempFile::new().unwrap();
    let evp = ev.path().display().to_string();
    let mut turns = vec![json!({"sh": format!("{edit} && {COMMIT}")})];
    for n in names {
        turns.push(json!({"call": {"tool": "run_check", "args": {"name": n}}}));
    }
    turns.push(
        json!({"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}),
    );
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": vec![Value::Array(turns)]}}),
    );
    let def = DEF.replace("$EV", &evp);
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("crates/a/src/lib.rs", ""),
            ("clients/swift/a.swift", ""),
        ],
        "project setup",
    );
    let d = s.start();
    let t = file_task_as(
        &d,
        "Light",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    std::fs::read_to_string(ev.path())
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn count(ev: &[String], what: &str) -> usize {
    ev.iter().filter(|e| *e == what).count()
}

#[test]
fn build_on_a_swift_change_runs_swift_build_and_nothing_else() {
    // `run_check build` once; the submit gate may run it again, so only the others are absolute.
    let ev = run("echo '//' >> clients/swift/a.swift", &["build"]);
    assert!(count(&ev, "RAN-SWIFT-BUILD") >= 1, "{ev:?}");
    assert_eq!(count(&ev, "RAN-CARGO-BUILD"), 0, "{ev:?}");
}

#[test]
fn the_submit_gate_of_a_swift_change_builds_the_client() {
    // No run_check call: the one run is the gate's.
    let ev = run("echo '//' >> clients/swift/a.swift", &[]);
    assert_eq!(count(&ev, "RAN-SWIFT-BUILD"), 1, "{ev:?}");
    assert_eq!(count(&ev, "RAN-CARGO-BUILD"), 0, "{ev:?}");
}

#[test]
fn a_crates_only_change_runs_no_client_check() {
    let ev = run("echo '//' >> crates/a/src/lib.rs", &["build"]);
    assert_eq!(count(&ev, "RAN-SWIFT-BUILD"), 0, "{ev:?}");
    assert!(count(&ev, "RAN-CARGO-BUILD") >= 1, "{ev:?}");
}
