// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Decision 1709: a develop check (`run_check` name `tests`) runs, of the exit scripts, only the
//! ones its own change adds or edits and the ones that were red for the task; the test step runs
//! the same list since decision 1762 (`test_step_own_exits`). The exit runner here is a fixture
//! that records the `MASON_EXIT_ONLY` it was started with, one line per run, so a run of the check
//! and a run of the test step are told apart by order and by the line, never by time.

use crate::support;
use mason_core::*;
use mason_daemon::http::render_logs;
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
suites = ["exit-scripts"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.exit-scripts]
command = "sh run-changed-exit-scripts.sh GDIR"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
uses = { test-suite = 1 }

[binding.unit]
when = ["development", "test_step"]

[impact]
"hello.txt" = ["exit-scripts"]
"#;

/// The exit runner: one line per run with the scripts the run was told to run, `unset` for a run
/// that selects by itself (the daemon's selection).
const RUNNER: &str = r#"#!/bin/sh
echo "only=${MASON_EXIT_ONLY:-unset}" >> "$1/runs"
echo "PASS s1"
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

    fn logs_with(&self, needle: &str) -> String {
        let mut logs = String::new();
        wait_for(needle, 180, || {
            logs = render_logs(&self.d, self.t.0);
            logs.contains(needle)
        });
        logs
    }

    /// The runs, once there are `n` of them (the test step's is the last).
    fn runs_when(&self, n: usize) -> Vec<String> {
        wait_for("the exit runner to have run", 180, || {
            self.runs().len() >= n
        });
        self.runs()
    }
}

/// A task whose agent commits `change`, asks for one `tests` check with `args`, and submits.
fn start(change: &str, args: serde_json::Value) -> Fx {
    let g = tempfile::tempdir().unwrap();
    let turns = json!([
        {"sh": format!("{change} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
        {"call": {"tool": "run_check", "args": args}},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [turns]}}));
    let def = DEF.replace("GDIR", &g.path().display().to_string());
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("run-changed-exit-scripts.sh", RUNNER),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(&d, "Own exits", "Do it.", true, TrustSource::Owner, false);
    Fx { _s: s, d, t, g }
}

const ADDS_A_SCRIPT: &str = "mkdir -p scripts/exit && echo 'exit 0' > scripts/exit/s40.sh \
                             && echo hello > hello.txt";

#[test]
fn a_check_runs_only_the_scripts_its_change_adds_and_the_test_step_selects_for_itself() {
    let fx = start(ADDS_A_SCRIPT, json!({"name": "tests"}));
    let logs = fx.logs_with("exit-scripts: passed");
    assert!(
        logs.contains("exit-scripts: 1 script(s): your own (s40). The test step runs the same; the scripts your change may affect run in the landing batch."),
        "{logs}"
    );
    // The check's run was told its script, and so was the test step's (the second, decision 1762).
    let runs = fx.runs_when(2);
    assert_eq!(runs[0], "only=scripts/exit/s40.sh", "{runs:?}");
    assert_eq!(runs[1], "only=scripts/exit/s40.sh", "{runs:?}");
    // A few scripts are not kept as the suite's green.
    let greens = mason_daemon::greenreuse::load(&fx.d.task_dir(fx.t));
    assert!(!greens.contains_key("exit-scripts"), "{greens:?}");
}

#[test]
fn a_check_of_a_change_with_no_exit_script_runs_none_and_says_the_test_step_does() {
    let fx = start("echo hello > hello.txt", json!({"name": "tests"}));
    let logs = fx.logs_with("exit-scripts: not run here, your change adds or edits no exit script");
    assert!(logs.contains("the test step runs none either"), "{logs}");
    // The test step has no script to run either: its suite is not selected and the runner is not
    // started (#2374 replaces the assertion that it was told `(none)`).
    wait_state(&fx.d, fx.t, State::Landed, 240);
    assert!(fx.runs().is_empty(), "{:?}", fx.runs());
}

#[test]
fn a_check_that_asks_for_everything_keeps_the_suites_own_selection() {
    let fx = start(
        "echo hello > hello.txt",
        json!({"name": "tests", "full": true, "why": "test"}),
    );
    fx.logs_with("exit-scripts: passed");
    // The check keeps the suite's own selection; the test step has no script of its own, so it
    // starts no runner (#2374 replaces the assertion that it was told `(none)`).
    let runs = fx.runs_when(1);
    assert_eq!(runs[0], "only=unset", "{runs:?}");
    wait_state(&fx.d, fx.t, State::Landed, 240);
    assert_eq!(fx.runs().len(), 1, "{:?}", fx.runs());
}
