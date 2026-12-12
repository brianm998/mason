// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Decision 1762: a task's test step runs, of the exit scripts, only the ones its change adds or
//! edits and the ones that were red for the task, as a develop check does (decision 1709), not the
//! coverage selection. The exit runner here is a fixture that records the `MASON_EXIT_ONLY` it was
//! started with, one line per run, so the runs are told apart by order and by the line, never by
//! time. The repository already holds `s41` and `s42`, which no change here touches.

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
suites = ["exit-scripts"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.exit-scripts]
command = "sh run-changed-exit-scripts.sh GDIR"
shard_command = "sh run-changed-exit-scripts.sh GDIR"
shards = 2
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
"scripts/exit/**" = ["exit-scripts"]
"#;

/// One line per run with the scripts it was told to run. Like the real runner it skips a script
/// that does not exist on the tree and prints `NONE` when it has nothing to run. While a file
/// `red` exists, a script that carries the edit `edited` fails; the base has no such edit.
const RUNNER: &str = r#"#!/bin/sh
echo "only=${MASON_EXIT_ONLY:-unset}" >> "$1/runs"
n=0; rc=0
for s in $MASON_EXIT_ONLY; do
  [ -e "$s" ] || continue
  n=1
  if [ -e "$1/red" ] && grep -q edited "$s"; then echo "FAIL $(basename "$s" .sh)"; rc=1
  else echo "PASS $(basename "$s" .sh)"; fi
done
[ "$n" = 0 ] && echo "NONE"
exit $rc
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

    /// The runs, once there are `n` of them.
    fn runs_when(&self, n: usize) -> Vec<String> {
        wait_for("the exit runner to have run", 180, || {
            self.runs().len() >= n
        });
        self.runs()
    }
}

fn commit(change: &str) -> serde_json::Value {
    json!([
        {"sh": format!("{change} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ])
}

/// A task whose agent commits each of `rounds` in turn, one per develop run.
fn start(rounds: &[&str], red: bool) -> Fx {
    let g = tempfile::tempdir().unwrap();
    if red {
        std::fs::write(g.path().join("red"), "").unwrap();
    }
    let dir = g.path().display().to_string();
    let turns: Vec<serde_json::Value> = rounds
        .iter()
        .map(|c| commit(&c.replace("GDIR", &dir)))
        .collect();
    let s = Scratch::new("false", json!({"steps": {"develop": turns}}));
    let def = DEF.replace("GDIR", &g.path().display().to_string());
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("run-changed-exit-scripts.sh", RUNNER),
            ("scripts/exit/s41.sh", "exit 0\n"),
            ("scripts/exit/s42.sh", "exit 0\n"),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(&d, "Own exits", "Do it.", true, TrustSource::Owner, false);
    Fx { _s: s, d, t, g }
}

const ADDS_S40: &str = "mkdir -p scripts/exit && echo 'exit 0' > scripts/exit/s43.sh \
                        && echo hello > hello.txt";

#[test]
fn a_test_step_runs_only_the_script_its_change_adds_and_records_no_green_of_the_suite() {
    let fx = start(&[ADDS_S40], false);
    let runs = fx.runs_when(1);
    assert_eq!(runs, ["only=scripts/exit/s43.sh"], "{runs:?}");
    wait_state(&fx.d, fx.t, State::Landed, 240);
    // One run only: s41 and s42, which the coverage selection could pick, were not run.
    assert_eq!(fx.runs().len(), 1, "{:?}", fx.runs());
    // A few scripts are not the suite's green at its base, nor proof for the tree.
    assert_eq!(
        fx.d.store
            .suite_green("scratch", "exit-scripts", "any")
            .unwrap(),
        None
    );
}

#[test]
fn a_test_step_with_no_exit_script_of_its_own_is_not_selected_and_the_task_lands() {
    // #2374 replaces the assertion that the runner was told `(none)` and its `PASS none` was
    // green: an empty list is now "not run" (`NotSelected`), the runner is not started, and the
    // task still lands.
    let fx = start(&["echo hello > hello.txt"], false);
    wait_state(&fx.d, fx.t, State::Landed, 240);
    assert!(fx.runs().is_empty(), "{:?}", fx.runs());
}

#[test]
fn a_script_that_was_red_in_an_earlier_test_step_runs_again_though_the_change_no_longer_edits_it() {
    // Round one edits s41, which fails. Round two takes the edit back out (so s41 is no longer the
    // change's own) and adds a file: the test step runs s41 again, as it was red, and nothing else.
    let fx = start(
        &[
            "echo '# edited' >> scripts/exit/s41.sh && echo hello > hello.txt",
            "rm -f GDIR/red && git checkout $(git merge-base origin/develop HEAD) -- scripts/exit/s41.sh \
             && echo again >> hello.txt",
        ],
        true,
    );
    wait_state(&fx.d, fx.t, State::Landed, 240);
    let runs = fx.runs();
    let n = runs.len();
    assert!(n >= 2, "{runs:?}");
    assert!(
        runs.iter().all(|r| r == "only=scripts/exit/s41.sh"),
        "{runs:?}"
    );
}
