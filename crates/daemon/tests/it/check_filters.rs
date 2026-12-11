// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2357: a `run_check tests` filter that names no test is answered before the check queues, so the
//! suite's filtered run never starts; a filter that names a test still runs. The commands are
//! fixtures that record their name in a file, never a clock.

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
rerun = "echo RAN-FILTERED {tests} >> $EV; echo 'test filtered ... ok'"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"

[binding.unit]
when = ["development", "test_step"]

[impact]
"crates/**" = ["full"]
"#;

const COMMIT: &str = "git add -A && git -c user.name=t -c user.email=t@t commit -qm change";

fn run(filters: &[&str]) -> Vec<String> {
    let ev = tempfile::NamedTempFile::new().unwrap();
    let evp = ev.path().display().to_string();
    let turns: Vec<Value> = vec![
        json!({"sh": format!("echo '//' >> crates/a/src/lib.rs && {COMMIT}")}),
        json!({"call": {"tool": "run_check", "args": {"name": "tests", "tests": filters}}}),
        json!({"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}),
    ];
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": vec![Value::Array(turns)]}}),
    );
    let def = DEF.replace("$EV", &evp);
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("crates/a/src/lib.rs", "#[test]\nfn real_one() {}\n"),
        ],
        "project setup",
    );
    let d = s.start();
    let t = file_task_as(
        &d,
        "Filters",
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

#[test]
fn a_filter_that_names_no_test_never_starts_the_filtered_run() {
    let ev = run(&["no_such_test", "s0001"]);
    assert!(!ev.iter().any(|e| e.starts_with("RAN-FILTERED")), "{ev:?}");
}

#[test]
fn a_filter_that_names_a_test_still_runs() {
    let ev = run(&["real_one"]);
    assert!(ev.iter().any(|e| e.starts_with("RAN-FILTERED")), "{ev:?}");
}
