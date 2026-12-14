// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2502: a task a landing split blamed for a suite runs that suite whole in its next
//! test step, though the stem narrowing would pick a few units and pass. Real git, real suites,
//! the real daemon; the landing side's mark is written the way the split writes it. No timing is
//! asserted: the develop turn waits on a file the test creates.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::time::Duration;
use support::*;

/// Whole, it runs two tests; narrowed, it runs the one it is given. Both are green: a red round
/// writes no notes file, and the note is what the test reads.
const CHECKS: &str = r#"#!/bin/sh
if [ "$1" = narrowed ]; then
  echo "1..1"; echo "ok 1 - picked"; exit 0
fi
echo "1..2"
echo "ok 1 - alpha"
echo "ok 2 - beta"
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
command = "sh checks.sh whole"
parser = "tap"
min_tests = 1
level = "unit"
narrow_command = "sh checks.sh narrowed {tests}"
narrow_tests = "tests/*_test.sh"
narrow_root = "tests/"
"#;

fn commit(gate: &std::path::Path) -> Value {
    json!([
        {"sh": format!("while [ ! -f {} ]; do sleep 0.1; done", gate.display())},
        {"sh": "echo '# BREAK' >> tests/a_test.sh && git add -A && git -c user.name=t -c user.email=t@t commit -qm break"},
        {"call": {"tool": "submit_change", "args": {"summary": "break", "head": "$HEAD"}}}
    ])
}

#[test]
fn a_blamed_task_runs_the_suite_whole_in_its_next_test_step() {
    let gate = std::env::temp_dir().join(format!("blamed-whole-gate-{}", std::process::id()));
    let _ = std::fs::remove_file(&gate);
    let s = Scratch::new("false", json!({"steps": {"develop": [commit(&gate)]}}));
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            ("checks.sh", CHECKS),
            ("tests/a_test.sh", "# a\n"),
            ("tests/b_test.sh", "# b\n"),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(
        &d,
        "Blamed",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    mason_daemon::blamed_whole::record(&d.task_dir(t), [&"checks".to_string()], 77);
    std::fs::write(&gate, "go").unwrap();
    let notes =
        || std::fs::read_to_string(d.task_dir(t).join("test-notes.txt")).unwrap_or_default();
    wait_for("the test step's notes", 120, || !notes().is_empty());
    let n = notes();
    let _ = std::fs::remove_file(&gate);
    assert!(
        n.contains("run whole: landing batch #77 found it red with this task alone"),
        "{n}"
    );
    assert!(!n.contains("narrowed to"), "{n}");
}
