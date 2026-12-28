// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #4145: a test step whose cargo suite has ended gives that suite's `test-suite` slot back while
//! it waits for the run beside it, which needs a slot of its own. The suites are fixtures that wait
//! on marker files (bounded), never on a clock.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::time::Duration;
use support::*;

fn definition(marks: &str, slots: u32) -> String {
    format!(
        r#"schema = 1
start = "develop"

[resource.compile]
count = 2

[resource.test-suite]
count = {slots}

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = {{ test-suite = 1 }}
suites = ["cargo-workspace", "exit-scripts"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.cargo-workspace]
build = "true"
command = "sh cargo.sh {marks}"
parser = "tap"
min_tests = 3
level = "unit"
uses = {{ test-suite = 1 }}

[suite.exit-scripts]
command = "sh run-changed-exit-scripts.sh {marks}"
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
"scripts/exit/**" = ["cargo-workspace", "exit-scripts"]
"#
    )
}

/// The cargo suite: it records its start and runs on until `go`.
const CARGO: &str = r#"#!/bin/sh
echo cargo-start >> "$1/events"
i=0
while [ ! -f "$1/go" ] && [ $i -lt 1800 ]; do sleep 0.1; i=$((i+1)); done
echo "1..3"
echo "ok 1 - a"
echo "ok 2 - b"
echo "ok 3 - c"
"#;

const EXITS: &str = r#"#!/bin/sh
echo exit-run >> "$1/events"
echo "PASS s1"
"#;

struct Fx {
    _s: Scratch,
    d: std::sync::Arc<mason_daemon::Daemon>,
    g: tempfile::TempDir,
}

impl Fx {
    fn new(slots: u32, tasks: usize) -> Fx {
        let g = tempfile::tempdir().unwrap();
        // Each change differs, so no task reuses another's green.
        let turns: Vec<Value> = (0..tasks)
            .map(|n| {
                json!([
                    {"sh": format!("mkdir -p scripts/exit && echo 'exit 0' > scripts/exit/s40.sh && echo {n} $$ $(date +%s) > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
                    {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
                ])
            })
            .collect();
        let s = Scratch::new("false", json!({"steps": {"develop": turns}}));
        let def = definition(&g.path().display().to_string(), slots);
        s.push_files(
            &[
                (".mason/mason.toml", def.as_str()),
                ("cargo.sh", CARGO),
                ("run-changed-exit-scripts.sh", EXITS),
                ("scripts/cargo-only.sh", "#!/bin/sh\nexit 0\n"),
            ],
            "project setup",
        );
        let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
        // The slots are all for the steps of this test: none is kept for landing.
        d.broker.set_landing_units(0);
        Fx { _s: s, d, g }
    }

    fn file(&self, title: &str) -> TaskId {
        file_task_as(&self.d, title, "Do it.", true, TrustSource::Owner, false)
    }

    fn count(&self, event: &str) -> usize {
        std::fs::read_to_string(self.g.path().join("events"))
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == event)
            .count()
    }

    /// The `list` of the resource view ("holders" or "waiting") that use a `test-suite` slot.
    fn slot_rows(&self, list: &str) -> Vec<Value> {
        self.d.broker.snapshot()[list]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| !r["uses"]["test-suite"].is_null())
            .cloned()
            .collect()
    }

    /// What the broker and each task are doing, for a wait that gave up.
    fn report(&self, tasks: &[TaskId]) -> String {
        let s = self.d.broker.snapshot();
        let mut out = format!("holders: {}\nwaiting: {}\n", s["holders"], s["waiting"]);
        for t in tasks {
            out.push_str(&describe_task(&self.d, *t));
        }
        out
    }

    /// Wait until `tasks` cargo runs have started and the run beside each is in line for a slot.
    /// A run beside that went first ends the wait at once: that order can never become this one.
    fn wait_in_line(&self, tasks: usize) {
        wait_poll("the cargo runs, and the runs beside in line", 180, || {
            if self.count("exit-run") > 0 {
                Poll::Never("a run beside had a slot before the cargo runs were let go".into())
            } else if self.count("cargo-start") == tasks && self.slot_rows("waiting").len() == tasks
            {
                Poll::Done
            } else {
                Poll::Pending
            }
        });
    }

    /// Let the cargo runs end, and wait for every exit-script run to be made.
    fn go(&self, tasks: usize) {
        std::fs::write(self.g.path().join("go"), "").unwrap();
        wait_for("every run beside to get a slot", 120, || {
            self.count("exit-run") >= tasks
        });
    }
}

#[test]
fn with_one_slot_both_suites_of_a_step_run_one_after_the_other() {
    let fx = Fx::new(1, 1);
    fx.file("One");
    fx.wait_in_line(1);
    // The view says that the slot's holder is itself waiting, and for what.
    let holders = fx.slot_rows("holders");
    assert_eq!(holders.len(), 1, "{holders:?}");
    assert_eq!(holders[0]["waiting_for"], json!(["test-suite"]));
    assert_eq!(fx.count("exit-run"), 0);
    fx.go(1);
}

#[test]
fn two_steps_sharing_two_slots_do_not_block_each_other() {
    let fx = Fx::new(2, 2);
    // Both slots are taken while the tasks reach their cargo suites, so that both cargo requests
    // are in line and are granted before either run beside asks. The daemon's own kind of lease,
    // held until dropped: a `mason run` request with no process behind it is swept away (#4145).
    fx.d.broker.set_limit("test-suite", 2).unwrap();
    let blocker = fx
        .d
        .broker
        .acquire_beside(
            TaskId(0),
            "blocker",
            mason_scheduler::Rank::new(true, 0, 0, 0, 0, false),
            mason_scheduler::Needs::of(&[("test-suite", 2)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap();
    let tasks = [fx.file("One"), fx.file("Two")];
    wait_for_reporting(
        "both cargo suites in line",
        180,
        || fx.slot_rows("waiting").len() == 2,
        || fx.report(&tasks),
    );
    drop(blocker);
    fx.wait_in_line(2);
    fx.go(2);
}
