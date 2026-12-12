// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2374: only executed tests are proof. An exit run that ran nothing (`NONE`), or whose passes were
//! all answered from elsewhere (`PASS sN (cached)`, the old `PASS none`), records no proof of the
//! suite; and the exit scripts are told `MASON_TESTS_ALREADY_RAN` only by a whole, proven cargo run.
//! The exit runner here is a fixture: it prints what `$1/mode` says, and records the variable it
//! was given. Outcomes only, no timing assertions.

use crate::support;
use mason_core::*;
use serde_json::json;
use std::time::Duration;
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
suites = [SUITES]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.cargo-workspace]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
uses = { test-suite = 1 }

[suite.exit-scripts]
command = "sh run-changed-exit-scripts.sh GDIR"
parser = "regex"
pass_regex = '^PASS (.+)$'
credit_regex = '\((?:cached|from cargo-workspace|deferred to cargo-workspace)\)$|^PASS none$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
uses = { test-suite = 1 }

[binding.unit]
when = ["development", "test_step"]

[impact]
"hello.txt" = ["cargo-workspace", "exit-scripts"]
"scripts/exit/**" = ["exit-scripts"]
"#;

const CHECKS: &str = r#"#!/bin/sh
echo "1..3"
echo "ok 1 - alpha"
echo "ok 2 - beta"
echo "ok 3 - gamma"
"#;

/// Prints per `$1/mode`: `cached` (one credited pass), `old` (the old `PASS none`), `none` (the
/// runner's `NONE`), anything else a real pass of each script it was given. Records the variable.
const RUNNER: &str = r#"#!/bin/sh
echo "ran=${MASON_TESTS_ALREADY_RAN:-unset}" >> "$1/runs"
mode=$(cat "$1/mode" 2>/dev/null)
case "$mode" in
  cached) echo "PASS s43 (cached)" ;;
  old) echo "PASS none" ;;
  none) echo "NONE" ;;
  *) for s in $MASON_EXIT_ONLY; do [ -e "$s" ] && echo "PASS $(basename "$s" .sh)"; done ;;
esac
exit 0
"#;

struct Fx {
    _s: Scratch,
    d: std::sync::Arc<mason_daemon::Daemon>,
    t: TaskId,
    g: tempfile::TempDir,
}

impl Fx {
    fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(self.g.path().join("runs"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Rows of `table` for the suite `exit-scripts` (or any suite named), read from the store.
    fn rows(&self, table: &str, suite: &str) -> i64 {
        let db = rusqlite::Connection::open(self.d.cfg.store_path()).unwrap();
        db.query_row(
            &format!("SELECT count(*) FROM {table} WHERE suite = ?1"),
            [suite],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn closing_note(&self) -> String {
        self.d.store.closing(self.t.0).unwrap().expect("closing").1
    }
}

/// A task whose one change is `change`, run through a test step over `suites`.
fn start(mode: &str, suites: &str, change: &str) -> Fx {
    let g = tempfile::tempdir().unwrap();
    std::fs::write(g.path().join("mode"), mode).unwrap();
    let turns = json!([
        {"sh": format!("{change} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [turns]}}));
    let def = DEF
        .replace("GDIR", &g.path().display().to_string())
        .replace("SUITES", suites);
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("run-changed-exit-scripts.sh", RUNNER),
            ("checks.sh", CHECKS),
            // The numbers below these are taken, so the task's own script is s43.
            ("scripts/exit/s41.sh", "exit 0\n"),
            ("scripts/exit/s42.sh", "exit 0\n"),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(&d, "Executed", "Do it.", true, TrustSource::Owner, false);
    Fx { _s: s, d, t, g }
}

const ADDS_S43: &str = "mkdir -p scripts/exit && echo 'exit 0' > scripts/exit/s43.sh \
                        && echo hello > hello.txt";

#[test]
fn a_test_step_with_no_exit_script_of_its_own_is_not_selected_and_records_nothing() {
    let fx = start("none", r#""exit-scripts""#, "echo hello > hello.txt");
    wait_state(&fx.d, fx.t, State::Landed, 240);
    // The runner was never started: an empty list is "not run", not a pass of a script `none`.
    assert!(fx.runs().is_empty(), "{:?}", fx.runs());
    assert!(
        fx.closing_note()
            .contains("exit-scripts: not selected for this change"),
        "{}",
        fx.closing_note()
    );
    assert_eq!(fx.rows("evidence", "exit-scripts"), 0);
    assert_eq!(fx.rows("task_greens", "exit-scripts"), 0);
}

#[test]
fn a_run_whose_only_passes_are_cached_is_reused_and_records_no_proof() {
    let fx = start("cached", r#""exit-scripts""#, ADDS_S43);
    wait_state(&fx.d, fx.t, State::Landed, 240);
    assert!(!fx.runs().is_empty());
    let note = fx.closing_note();
    assert!(!note.contains("green, with proof"), "{note}");
    assert!(
        note.contains("exit-scripts: green (evidence for this exact tree)"),
        "{note}"
    );
    assert_eq!(fx.rows("evidence", "exit-scripts"), 0);
    assert_eq!(fx.rows("task_greens", "exit-scripts"), 0);
}

#[test]
fn a_runner_that_prints_the_old_pass_none_is_no_longer_green_with_proof() {
    let fx = start("old", r#""exit-scripts""#, ADDS_S43);
    wait_state(&fx.d, fx.t, State::Landed, 240);
    assert!(!fx.runs().is_empty());
    assert!(
        !fx.closing_note().contains("green, with proof"),
        "{}",
        fx.closing_note()
    );
    assert_eq!(fx.rows("evidence", "exit-scripts"), 0);
    assert_eq!(fx.rows("task_greens", "exit-scripts"), 0);
}

#[test]
fn a_run_that_executed_a_script_is_still_proven() {
    // The control: a real pass of the task's own script is proof of the task, as before.
    let fx = start("real", r#""exit-scripts""#, ADDS_S43);
    wait_state(&fx.d, fx.t, State::Landed, 240);
    assert!(
        fx.closing_note()
            .contains("exit-scripts: green, with proof"),
        "{}",
        fx.closing_note()
    );
    // The test step's own-scripts run is narrowed, so it records no green of the suite either
    // way (decision 1762); the executed pass is what makes the suite proven for the step.
}

#[test]
fn the_exit_scripts_are_told_the_cargo_suite_ran_only_after_a_whole_proven_run() {
    // The cargo suite here has no way to narrow, so it runs whole and is proven: the exit runner
    // that follows (or runs beside it) is told. A narrowed `Proven` run, a `Reused`, `Flaky` or
    // `Excused` one is not (unit test `cargo_suite_ran`), so those scripts run their own cargo
    // lines.
    let fx = start("real", r#""cargo-workspace", "exit-scripts""#, ADDS_S43);
    wait_state(&fx.d, fx.t, State::Landed, 240);
    assert!(fx.runs().iter().any(|r| r == "ran=1"), "{:?}", fx.runs());
}
