// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Task 4311: the run at the base of a red exit-scripts test step names the scripts that really
//! failed (`MASON_EXIT_ONLY`). The exit runner here is a fixture that records what it was started
//! with; with no list it stands for the coverage selection, which at the base holds only `s41`.
//! The task's testing level is `full` with `override`, so the step itself runs with no list (a plain
//! filed `full` picks as `medium` does, decision 4060). No timing assertions.

use crate::support;
use mason_core::*;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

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

/// A script fails when its file says `red`. Runs at the base are recorded in `base`, the rest are
/// not. A file `unrun` makes the runner print an unrun `s19` on the change; a file `skip` makes a
/// base run print nothing for any script.
const RUNNER: &str = r#"#!/bin/sh
case "$PWD" in *base-exit-scripts*) at=base ;; *) at=change ;; esac
[ "$at" = base ] && echo "only=${MASON_EXIT_ONLY:-unset}" >> "$1/base"
list=${MASON_EXIT_ONLY:-}
if [ -z "$list" ]; then
  if [ "$at" = base ]; then list=scripts/exit/s41.sh; else list="scripts/exit/s18.sh scripts/exit/s41.sh"; fi
fi
rc=0
if [ "$at" = base ] && [ -e "$1/skip" ]; then echo "PASS s41"; exit 0; fi
for s in $list; do
  [ -e "$s" ] || continue
  if grep -q red "$s"; then echo "FAIL $(basename "$s" .sh)"; rc=1
  else echo "PASS $(basename "$s" .sh)"; fi
done
if [ "$at" = change ] && [ -e "$1/unrun" ]; then
  echo "FAIL s19 (not run: out of time; run the check again to continue)"; rc=1
fi
exit $rc
"#;

struct Fx {
    _s: Scratch,
    d: Arc<mason_daemon::Daemon>,
    t: TaskId,
    g: tempfile::TempDir,
}

impl Fx {
    fn base_runs(&self) -> Vec<String> {
        std::fs::read_to_string(self.g.path().join("base"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

/// `s18` is red on the base and so on the change, which only adds `hello.txt`.
fn start(marks: &[&str]) -> Fx {
    let g = tempfile::tempdir().unwrap();
    for m in marks {
        std::fs::write(g.path().join(m), "").unwrap();
    }
    let turn = json!([
        {"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [turn]}}));
    let def = DEF.replace("GDIR", &g.path().display().to_string());
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("run-changed-exit-scripts.sh", RUNNER),
            ("scripts/exit/s18.sh", "# red\n"),
            ("scripts/exit/s19.sh", "exit 0\n"),
            ("scripts/exit/s41.sh", "exit 0\n"),
        ],
        "project setup",
    );
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.auto_retry_delays = vec![];
    });
    let t = file_task_as(&d, "Base run", "Do it.", true, TrustSource::Owner, false);
    for (key, value) in [("testing.level", "full"), ("testing.override", "true")] {
        d.store
            .set_task_override(t.0, key, value, "owner", 1)
            .unwrap();
    }
    Fx { _s: s, d, t, g }
}

#[test]
fn a_red_script_outside_the_base_selection_is_run_at_the_base_and_excused() {
    let fx = start(&[]);
    wait_state(&fx.d, fx.t, State::Landed, 240);
    assert_eq!(fx.base_runs(), ["only=scripts/exit/s18.sh"]);
}

#[test]
fn a_red_script_the_base_run_did_not_run_is_reported_as_not_checked_there() {
    let fx = start(&["skip"]);
    wait_for("the red to go back to development", 240, || {
        fx.d.store
            .read_since(0, 5000)
            .unwrap()
            .iter()
            .any(|e| matches!(&e.event.kind, EventKind::SentBack { task, .. } if *task == fx.t))
    });
    // The feedback is on file before the send-back shows.
    let said = std::fs::read_to_string(fx.d.task_dir(fx.t).join("feedback-history.txt")).unwrap();
    assert!(
        said.contains("Not checked at the base (the base run did not run them): s18."),
        "{said}"
    );
    assert_ne!(state_of(&fx.d, fx.t), State::Landed);
}

#[test]
fn a_script_not_run_for_lack_of_time_is_not_in_the_base_runs_list() {
    let fx = start(&["unrun"]);
    wait_for("the base run", 240, || !fx.base_runs().is_empty());
    assert_eq!(fx.base_runs()[0], "only=scripts/exit/s18.sh");
}
