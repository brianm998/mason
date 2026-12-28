// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #1609: `run_check` runs `exit-scripts` beside the cargo suite in an unscoped check (of a change
//! that adds an exit script, decision 1709), reports
//! each suite on its own, runs again after cargo the scripts that run left unanswered, and
//! carries no green from such a run. The suites are fixtures that wait on each other's marker
//! files (bounded), never on a clock.

use crate::support;
use mason_core::*;
use mason_daemon::http::render_logs;
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use support::*;

const HEAD: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 2

[resource.test-suite]
count = 2

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.land]
type = "landing"
category = "landing"
"#;

/// The cargo suite: it records its start, waits (bounded) for the exit run's marker, and is green
/// only if that marker is there. `hold-cargo` makes it wait for `release` as well.
const CARGO: &str = r#"#!/bin/sh
G=$1
echo $$ > "$G/cargo-pid"
echo cargo-start >> "$G/events"
i=0
while [ ! -f "$G/exit-started" ] && [ $i -lt 900 ]; do sleep 0.1; i=$((i+1)); done
i=0
while [ -f "$G/hold-cargo" ] && [ ! -f "$G/release" ] && [ $i -lt 900 ]; do sleep 0.1; i=$((i+1)); done
echo "1..4"
if [ -f "$G/exit-started" ]; then echo "ok 1 - exit started first"; else echo "not ok 1 - exit never started"; fi
if [ -f "$G/cargo-red" ]; then echo "not ok 2 - red"; else echo "ok 2 - fine"; fi
echo "ok 3 - c"
echo "ok 4 - d"
echo cargo-end >> "$G/events"
[ ! -f "$G/cargo-red" ] && [ -f "$G/exit-started" ]
"#;

/// The exit runner: it records its start first. A script `s9` is deferred when the daemon says the
/// cargo run is beside it and `with-deferred` is set; the cargo run answers it when `s9` is in the
/// list it gets, otherwise it runs here.
const EXITS: &str = r#"#!/bin/sh
G=$1
echo $$ > "$G/exit-pid"
echo exit-start >> "$G/events"
touch "$G/exit-started"
echo "defer=${MASON_CARGO_ONLY_DEFER:-unset} ran=${MASON_TESTS_ALREADY_RAN:-unset} passed=${MASON_CARGO_ONLY_PASSED:-}" >> "$G/exit-env"
i=0
while [ -f "$G/hold-exit" ] && [ ! -f "$G/release" ] && [ $i -lt 900 ]; do sleep 0.1; i=$((i+1)); done
if [ -f "$G/exit-red" ]; then echo "FAIL s2"; echo exit-end >> "$G/events"; exit 1; fi
case " ${MASON_CARGO_ONLY_PASSED:-} " in
  *" s9 "*) echo "PASS s9 (from cargo-workspace)" ;;
  *)
    if [ "${MASON_CARGO_ONLY_DEFER:-}" = 1 ] && [ -f "$G/with-deferred" ]; then
      echo "PASS s9 (deferred to cargo-workspace)"
    else
      echo "ran s9 here" >> "$G/events"
      echo "PASS s9"
    fi ;;
esac
echo "PASS s1"
echo exit-end >> "$G/events"
"#;

/// scripts/cargo-only.sh in the scratch repository: the cargo run answers `s9` when `answer` is set.
fn cargo_only(g: &Path) -> String {
    format!(
        r#"#!/bin/sh
if [ "$1" = run ] && [ -n "${{MASON_CARGO_ONLY_EXTRAS:-}}" ] && [ -f "{}/answer" ]; then
  echo "test cargo-only/s9 ... ok"
fi
exit 0
"#,
        g.display()
    )
}

fn definition(g: &Path) -> String {
    let g = g.display();
    format!(
        r#"{HEAD}
[step.test]
type = "test"
category = "testing"
uses = {{ test-suite = 1 }}
suites = ["cargo-workspace", "exit-scripts"]
on_red = "develop"
max_rounds = 2
next = "land"

[suite.cargo-workspace]
command = "MASON_G={g} sh cargo.sh {g}"
parser = "tap"
min_tests = 3
level = "unit"
uses = {{ test-suite = 1 }}

[suite.exit-scripts]
command = "MASON_G={g} sh run-changed-exit-scripts.sh {g}"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
uses = {{ test-suite = 1 }}

[binding.unit]
when = ["development", "test_step"]

[impact]
"hello.txt" = ["cargo-workspace", "exit-scripts"]
"#
    )
}

struct Fx {
    _s: Scratch,
    d: std::sync::Arc<mason_daemon::Daemon>,
    t: TaskId,
    g: tempfile::TempDir,
}

impl Fx {
    fn events(&self) -> Vec<String> {
        std::fs::read_to_string(self.g.path().join("events"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The task's logs once they hold `needle` (the check's reply is part of them).
    fn logs_with(&self, needle: &str) -> String {
        let mut logs = String::new();
        wait_for_reporting(
            needle,
            180,
            || {
                logs = render_logs(&self.d, self.t.0);
                logs.contains(needle)
            },
            || render_logs(&self.d, self.t.0),
        );
        logs
    }
}

/// A task whose agent commits a change that selects both suites and asks for one check.
fn start(flags: &[&str]) -> Fx {
    let g = tempfile::tempdir().unwrap();
    for f in flags {
        std::fs::write(g.path().join(f), "").unwrap();
    }
    let turns = json!([
        {"sh": "mkdir -p scripts/exit && echo 'exit 0' > scripts/exit/s40.sh && echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "run_check", "args": {"name": "tests"}}},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [turns]}}));
    let def = definition(g.path());
    let only = cargo_only(g.path());
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("cargo.sh", CARGO),
            ("run-changed-exit-scripts.sh", EXITS),
            ("scripts/cargo-only.sh", only.as_str()),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    // Both slots are for the two suites this test puts side by side: none is kept for landing.
    d.broker.set_landing_units(0);
    let t = file_task_as(&d, "Beside", "Do it.", true, TrustSource::Owner, false);
    Fx { _s: s, d, t, g }
}

fn at(events: &[String], what: &str, nth: usize) -> usize {
    events
        .iter()
        .enumerate()
        .filter(|(_, e)| *e == what)
        .nth(nth)
        .map(|(i, _)| i)
        .unwrap_or_else(|| panic!("no {what} #{nth} in {events:?}"))
}

#[test]
fn exit_scripts_start_before_the_cargo_suite_ends_and_both_verdicts_are_in_the_reply() {
    let fx = start(&[]);
    let logs = fx.logs_with("exit-scripts: passed");
    // The cargo fixture is green only if the exit run's marker was there while it ran.
    assert!(logs.contains("cargo-workspace: passed"), "{logs}");
    assert!(logs.contains("exit-scripts: passed"), "{logs}");
    let ev = fx.events();
    assert!(at(&ev, "exit-start", 0) < at(&ev, "cargo-end", 0), "{ev:?}");
    // The cargo suite is a green of the tree; the exit run, of the change's own script only, is not
    // kept as one (decision 1709). It was beside the cargo suite.
    let greens = mason_daemon::greenreuse::load(&fx.d.task_dir(fx.t));
    assert!(!greens.contains_key("exit-scripts"), "{greens:?}");
    assert!(greens.contains_key("cargo-workspace"), "{greens:?}");
    let env = std::fs::read_to_string(fx.g.path().join("exit-env")).unwrap();
    assert!(
        env.lines().next().unwrap().starts_with("defer=1 ran=1"),
        "{env}"
    );
}

#[test]
fn a_red_cargo_suite_and_a_green_exit_run_are_each_reported_and_the_check_is_red() {
    let fx = start(&["cargo-red"]);
    let logs = fx.logs_with("cargo-workspace: FAILED");
    assert!(logs.contains("exit-scripts: passed"), "{logs}");
}

#[test]
fn a_red_exit_run_and_a_green_cargo_suite_are_each_reported_and_the_check_is_red() {
    let fx = start(&["exit-red"]);
    let logs = fx.logs_with("exit-scripts: FAILED");
    assert!(logs.contains("cargo-workspace: passed"), "{logs}");
}

#[test]
fn a_deferred_script_the_cargo_run_does_not_answer_runs_after_the_cargo_suite() {
    let fx = start(&["with-deferred"]);
    let logs = fx.logs_with("exit-scripts runs again after cargo-workspace");
    assert!(
        logs.contains("exit-scripts runs again after cargo-workspace"),
        "{logs}"
    );
    wait_for("the run after the cargo suite", 180, || {
        fx.events().iter().any(|e| e == "ran s9 here")
    });
    let ev = fx.events();
    // The first run deferred s9; the run again, after cargo, ran it.
    assert!(at(&ev, "exit-start", 1) > at(&ev, "cargo-end", 0), "{ev:?}");
    assert!(
        at(&ev, "ran s9 here", 0) > at(&ev, "cargo-end", 0),
        "{ev:?}"
    );
}

#[test]
fn a_deferred_script_the_cargo_run_answers_is_not_run_again() {
    let fx = start(&["with-deferred", "answer"]);
    let logs = fx.logs_with("exit-scripts: passed");
    assert!(!logs.contains("runs again after"), "{logs}");
    let ev = fx.events();
    assert!(!ev.iter().any(|e| e == "ran s9 here"), "{ev:?}");
}

#[test]
fn no_green_is_carried_while_a_deferred_script_is_unanswered() {
    let fx = start(&["with-deferred", "cargo-red"]);
    fx.logs_with("runs again after cargo-workspace");
    let greens = mason_daemon::greenreuse::load(&fx.d.task_dir(fx.t));
    assert!(!greens.contains_key("exit-scripts"), "{greens:?}");
    assert!(!greens.contains_key("cargo-workspace"), "{greens:?}");
}

fn alive(pid_file: &Path) -> bool {
    let Ok(pid) = std::fs::read_to_string(pid_file) else {
        return false;
    };
    std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[test]
fn cancelling_the_task_stops_both_suites() {
    let fx = start(&["hold-cargo", "hold-exit"]);
    let g = fx.g.path().to_path_buf();
    wait_for("both suites to be running", 180, || {
        alive(&g.join("cargo-pid")) && alive(&g.join("exit-pid"))
    });
    fx.d.emit(EventKind::Canceled {
        task: fx.t,
        delete_branch: false,
    })
    .unwrap();
    wait_for("both suites to be stopped", 180, || {
        !alive(&g.join("cargo-pid")) && !alive(&g.join("exit-pid"))
    });
    // Neither got to write its end marker.
    let ev = fx.events();
    assert!(
        !ev.iter().any(|e| e == "cargo-end" || e == "exit-end"),
        "{ev:?}"
    );
}
