// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3154: a develop `run_check` requests its quick suites (no build of their own, neither the
//! cargo suite nor the exit scripts) together, not one after another, with at most
//! `CHECK_LANES` of them out at once, and each keeps its own verdict and log. The suites are
//! fixtures that wait on each other's marker files (bounded), never on a clock: run one after
//! another, the first would wait for markers the later ones never get to write.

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
count = 8

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.land]
type = "landing"
category = "landing"
"#;

/// A quick suite: it records its start and how many suites are running (itself included), then
/// waits (bounded) until `GATE` many have started and, with `hold`, until `release` exists.
/// `lint-b` prints `boom-b` and is red when `b-red` is set.
const LINT: &str = r#"#!/bin/sh
G=$1
N=$2
GATE=$3
mkdir -p "$G/running"
touch "$G/running/$N"
ls "$G/running" | wc -l | tr -d ' ' >> "$G/counts"
touch "$G/started-$N"
i=0
while [ "$(ls "$G" | grep -c '^started-')" -lt "$GATE" ] && [ $i -lt 900 ]; do sleep 0.1; i=$((i+1)); done
i=0
while [ -f "$G/hold" ] && [ ! -f "$G/release" ] && [ $i -lt 900 ]; do sleep 0.1; i=$((i+1)); done
rm -f "$G/running/$N"
if [ "$(ls "$G" | grep -c '^started-')" -lt "$GATE" ]; then echo "FAIL $N (the others never started)"; exit 1; fi
if [ "$N" = lint-b ] && [ -f "$G/b-red" ]; then echo "boom-b"; echo "FAIL $N"; exit 1; fi
echo "own-output-$N"
touch "$G/done-$N"
echo "PASS $N"
"#;

fn definition(g: &Path, names: &[String], gate: usize) -> String {
    let g = g.display();
    let list = names
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let mut d = format!(
        r#"{HEAD}
[step.test]
type = "test"
category = "testing"
uses = {{ test-suite = 1 }}
suites = [{list}]
on_red = "develop"
max_rounds = 2
next = "land"

[binding.unit]
when = ["development", "test_step"]

[impact]
"#
    );
    d += &format!("\"hello.txt\" = [{list}]\n");
    for n in names {
        d += &format!(
            r#"
[suite.{n}]
command = "sh lint.sh {g} {n} {gate}"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
uses = {{ test-suite = 1 }}
"#
        );
    }
    d
}

struct Fx {
    _s: Scratch,
    d: std::sync::Arc<mason_daemon::Daemon>,
    t: TaskId,
    g: tempfile::TempDir,
}

impl Fx {
    fn started(&self) -> usize {
        std::fs::read_dir(self.g.path())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("started-")
            })
            .count()
    }

    /// The most suites that were running at the moment one of them started.
    fn peak(&self) -> usize {
        std::fs::read_to_string(self.g.path().join("counts"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .max()
            .unwrap_or(0)
    }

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

/// A task whose agent commits a change that selects every suite and asks for one check.
fn start(n: usize, gate: usize, flags: &[&str]) -> Fx {
    let g = tempfile::tempdir().unwrap();
    for f in flags {
        std::fs::write(g.path().join(f), "").unwrap();
    }
    let turns = json!([
        {"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "run_check", "args": {"name": "tests"}}},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": [turns]}}));
    let names: Vec<String> = (0..n)
        .map(|i| format!("lint-{}", (b'a' + i as u8) as char))
        .collect();
    let def = definition(g.path(), &names, gate);
    s.push_files(
        &[(".mason/mason.toml", def.as_str()), ("lint.sh", LINT)],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(&d, "Lanes", "Do it.", true, TrustSource::Owner, false);
    Fx { _s: s, d, t, g }
}

#[test]
fn a_checks_off_machine_suites_are_requested_together() {
    // Each suite is green only if all three have started: one after another, the first would
    // end red when the others never start.
    let fx = start(3, 3, &[]);
    fx.logs_with("lint-a: passed");
    fx.logs_with("lint-b: passed");
    let logs = fx.logs_with("lint-c: passed");
    for n in ["lint-a", "lint-b", "lint-c"] {
        assert!(logs.contains(&format!("{n}: passed")), "{logs}");
    }
    assert_eq!(fx.started(), 3);
    assert_eq!(fx.peak(), 3, "all three were running at once");
}

#[test]
fn a_check_holds_no_more_than_its_cap_of_runner_units() {
    // Six suites; the first four hold open until `release`, which is written only once four
    // have started. A fifth running beside them would show in the count.
    let fx = start(6, 4, &["hold"]);
    let g = fx.g.path().to_path_buf();
    wait_for("four suites to be running together", 180, || {
        fx.started() >= 4
    });
    std::fs::write(g.join("release"), "").unwrap();
    // The reply is cut short in the log, so each suite's own marker says it passed.
    wait_for("all six suites to pass", 180, || {
        ["a", "b", "c", "d", "e", "f"]
            .iter()
            .all(|n| g.join(format!("done-lint-{n}")).exists())
    });
    assert_eq!(fx.peak(), 4, "four at once, never a fifth");
}

#[test]
fn each_suite_keeps_its_own_verdict_and_log() {
    let fx = start(3, 3, &["b-red"]);
    let logs = fx.logs_with("lint-b: FAILED");
    assert!(logs.contains("lint-a: passed"), "{logs}");
    assert!(logs.contains("lint-c: passed"), "{logs}");
    let at_b = logs.find("lint-b: FAILED").unwrap();
    let after_b = &logs[at_b..];
    assert!(after_b.contains("boom-b"), "{logs}");
    // The red suite's output is not under the green ones' lines.
    let before_b = &logs[..at_b];
    assert!(!before_b.contains("boom-b"), "{logs}");
    // Each run wrote a log of its own.
    let dir = fx.d.task_dir(fx.t);
    let own: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter(|t| t.contains("own-output-lint-a") || t.contains("boom-b"))
        .collect();
    assert!(own
        .iter()
        .all(|t| !(t.contains("own-output-lint-a") && t.contains("boom-b"))));
}

#[test]
fn two_lanes_that_end_together_still_answer_the_agent() {
    // Both suites hold until the owner skips testing, so both lanes end early. The gate that
    // paces resumptions has just let its batch go, so whoever asks for the slot back waits in it:
    // two lanes queueing there for the one task would leave one waiting for ever.
    let fx = start(2, 2, &["hold"]);
    wait_for("both suites to be running", 180, || fx.started() >= 2);
    for other in 0..mason_daemon::pacing::RESUME_BATCH as u64 {
        fx.d.pace_resume(TaskId(900_000 + other), &|| true);
    }
    fx.d.store
        .add_debt(
            fx.t.0,
            "scratch",
            "step:test",
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
    fx.logs_with("The skip arrived while the check ran");
}
