// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! A step whose process passes its memory limit is stopped, and says which program, how much
//! memory and which test. It is no result: neither a red round nor a red base, and it is not run
//! again by itself. (On 2026-12-28 one runaway test took the whole Mac down twice.)
//!
//! No test uses much memory: the limit is 1 MB, which any process is over, or the reading is
//! made up. Nothing here asserts how long anything took.

use crate::support;
use mason_core::*;
use mason_daemon::memguard;
use mason_daemon::Daemon;
use mason_platform::memory::Machine;
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::memory::{Reader, Stop, Why};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use support::*;

/// Names a test and runs until it is stopped.
const RUN: &str = r#"#!/bin/sh
echo run >> "$1"
echo "test pictures::every_pixel ... "
while :; do sleep 0.2; done
"#;

fn definition(log: &Path) -> String {
    format!(
        r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["pictures"]
on_red = "develop"
max_rounds = 3
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.pictures]
command = "sh run.sh {log}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
timeout = "10m"
memory_limit_mb = 1
"#,
        log = log.display()
    )
}

struct Fx {
    _s: Scratch,
    d: Arc<Daemon>,
    t: TaskId,
    dir: tempfile::TempDir,
}

impl Fx {
    fn runs(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("ran"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

/// Why a step of `t` failed, once one has.
fn failure(d: &Arc<Daemon>, t: TaskId) -> (String, Option<FailCause>) {
    let mut got = None;
    wait_for_reporting(
        "the step to fail",
        120,
        || {
            got = find(d, |k| match k {
                EventKind::StepFailed {
                    task,
                    reason,
                    cause,
                    ..
                } if *task == t => Some((reason.clone(), *cause)),
                _ => None,
            });
            got.is_some()
        },
        || {
            let batches = d.store.batches(Some("scratch"), 10).unwrap_or_default();
            format!("{}\nbatches: {batches:#?}", describe_task(d, t))
        },
    );
    got.unwrap()
}

fn find<T>(d: &Arc<Daemon>, f: impl Fn(&EventKind) -> Option<T>) -> Option<T> {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .find_map(|e| f(&e.event.kind))
}

fn start() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [[
            {"sh": "touch new && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
            {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
        ]]}}),
    );
    let def = definition(&dir.path().join("ran"));
    s.push_files(&[(".mason/mason.toml", &def), ("run.sh", RUN)], "setup");
    let d = s.start();
    let t = file_task_as(&d, "Pictures", "Do it.", true, TrustSource::Owner, false);
    Fx { _s: s, d, t, dir }
}

fn says_what_happened(reason: &str) {
    for part in [
        "stopped at the memory limit: ",
        "one process may use 1 MB",
        "last test in its output: pictures::",
        "memory_limit_mb",
    ] {
        assert!(reason.contains(part), "no {part:?} in: {reason}");
    }
}

#[test]
fn a_test_over_its_memory_limit_is_no_result_and_is_not_run_again() {
    let fx = start();
    let (reason, cause) = failure(&fx.d, fx.t);
    says_what_happened(&reason);
    assert_eq!(cause, Some(FailCause::MemoryLimit), "{reason}");
    assert_eq!(fx.runs(), 1, "neither a rerun nor a run at the base");
    mason_daemon::autoretry::pass(&fx.d);
    let retried = |k: &EventKind| matches!(k, EventKind::Retried { .. }).then_some(());
    let sent_back = |k: &EventKind| matches!(k, EventKind::SentBack { .. }).then_some(());
    assert!(find(&fx.d, retried).is_none(), "retried by itself");
    assert!(find(&fx.d, sent_back).is_none(), "blamed on the change");
}

#[test]
fn a_landing_over_its_memory_limit_ends_with_the_reason() {
    // Only the landing tests this change, and its suite never passes.
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let def = format!(
        r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.pictures]
command = "sh run.sh {log}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
timeout = "10m"
memory_limit_mb = 1
"#,
        log = log.display()
    );
    let w = lw::world(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"pictures\"]\n",
        &[(".mason/mason.toml", &def), ("run.sh", RUN)],
    );
    let t = w.task("Pictures", &[("new", "x\n")]);
    let (reason, _) = failure(&w.d, t);
    assert!(reason.starts_with("landing failed: "), "{reason}");
    says_what_happened(&reason);
    let runs = std::fs::read_to_string(&log).unwrap().lines().count();
    assert_eq!(runs, 1, "neither held and run again, nor run at the base");
    assert_eq!(w.sent_back(t), None, "blamed on the change");
    assert!(!w.landed(t));
}

fn gb(total: u64, available: u64) -> Machine {
    Machine {
        total_mb: total * 1024,
        available_mb: available * 1024,
        compressed_mb: 0,
    }
}

#[test]
fn a_machine_running_out_ends_the_largest_step_process_and_holds_new_steps() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    let host = |id: &str, script: &str| {
        let mut o = SpawnOptions::new(
            d.cfg.host_bin.clone(),
            d.cfg.hosts_dir(),
            id,
            &["sh", "-c", script],
        );
        o.heartbeat = std::time::Duration::from_millis(50);
        spawn_host(&o).unwrap().dir
    };
    let small = host("small", "while :; do sleep 0.2; done");
    let large = host("large", "echo 'test big::one ... '; exec tail -f /dev/null");
    // The program shows once the shell has become it.
    let reader = Reader {
        footprint: |pid| {
            let large = mason_platform::memory::program(pid).is_some_and(|p| p.ends_with("tail"));
            Some(if large { 90 } else { 2 } * 1024 * 1024 * 1024)
        },
        ..Reader::default()
    };
    wait_for("the large program", 60, || {
        memguard::running(&[d.cfg.hosts_dir()])
            .iter()
            .filter(|r| r.dir == large)
            .any(|r| {
                mason_step_host::memory::largest(&reader, r.root, &[]).is_some_and(|l| l.1 > 9000)
            })
    });

    let mut decider = memguard::Decider::default();
    let out = gb(256, 5);
    memguard::tick(&d, &mut decider, &out, &reader);
    assert_eq!(Stop::read(&large), None, "one reading is not enough");
    assert!(memguard::alerts(&d).iter().any(|a| a.0 == "memory_low"));
    memguard::tick(&d, &mut decider, &out, &reader);

    let stop = Stop::of_step(&large).expect("the largest is stopped");
    assert_eq!(stop.used_mb, 90 * 1024);
    assert!(matches!(stop.why, Why::Machine { free_mb: 5120, .. }));
    assert_eq!(stop.last_test.as_deref(), Some("big::one"));
    wait_for("the stopped step to end", 60, || {
        large.join("exit.kv").exists()
    });
    assert_eq!(Stop::read(&small), None);
    assert!(!small.join("exit.kv").exists(), "the others go on");

    memguard::tick(&d, &mut decider, &gb(256, 100), &reader);
    assert!(!memguard::alerts(&d).iter().any(|a| a.0 == "memory_low"));
    mason_step_host::client::stop_or_reap(&small, 0, "test");
}
