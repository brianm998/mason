// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! A step whose process passes its memory limit is stopped, and says which program, how much
//! memory and which test. It is no result: neither a red round nor a red base, and it is not run
//! again by itself. (On 2026-12-28 one runaway test took the whole Mac down twice.)
//!
//! When unrelated tasks meet the same stop, and the base does too, it is one machine problem: the
//! tasks wait for it instead of failing one by one (decision 4648).
//!
//! No test uses much memory: the limit is 1 MB, which any process is over, or the reading is
//! made up. Nothing here asserts how long anything took.

use crate::support;
use mason_core::*;
use mason_daemon::memguard;
use mason_daemon::suiteproblem as sp;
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
    assert!(sp::book(&fx.d, "scratch").problems.is_empty());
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

/// Stops as [`RUN`] does until the file `$2` is there, and says which task ran it.
const HELD_RUN: &str = r#"#!/bin/sh
echo "$MASON_TASK" >> "$1"
if [ -f "$2" ]; then echo "test pictures::every_pixel ... ok"; exit 0; fi
echo "test pictures::every_pixel ... "
while :; do sleep 0.2; done
"#;

/// Stops only on a tree with a task's change in it: the base passes.
const CHANGE_RUN: &str = r#"#!/bin/sh
echo run >> "$1"
if ! ls new* >/dev/null 2>&1; then echo "test pictures::every_pixel ... ok"; exit 0; fi
echo "test pictures::every_pixel ... "
while :; do sleep 0.2; done
"#;

struct Many {
    s: Scratch,
    d: Arc<Daemon>,
    dir: tempfile::TempDir,
}

impl Many {
    fn def(dir: &Path, limit_mb: u64) -> String {
        let (log, fixed) = (dir.join("ran"), dir.join("fixed"));
        definition(&log)
            .replace(
                &format!("sh run.sh {}", log.display()),
                &format!("sh run.sh {} {}", log.display(), fixed.display()),
            )
            .replace(
                "memory_limit_mb = 1\n",
                &format!("memory_limit_mb = {limit_mb}\n"),
            )
    }

    /// Each task's change is the file `touched` (a shell word).
    fn start(script: &str, touched: &str) -> Many {
        let dir = tempfile::tempdir().unwrap();
        let s = Scratch::new(
            "false",
            json!({"steps": {"develop": [[
                {"sh": format!("echo x > {touched} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
                {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
            ]]}}),
        );
        let def = Many::def(dir.path(), 1);
        s.push_files(&[(".mason/mason.toml", &def), ("run.sh", script)], "setup");
        let d = s.start_with(|c| c.base_red_poll = std::time::Duration::from_millis(200));
        Many { s, d, dir }
    }

    fn task(&self, title: &str) -> TaskId {
        file_task_as(&self.d, title, "Do it.", true, TrustSource::Owner, false)
    }

    fn ran(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("ran"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Two tasks over the limit, one after the other: both are held.
    fn two_held(&self) -> (TaskId, TaskId) {
        let a = self.task("First");
        let (_, cause) = failure(&self.d, a);
        assert_eq!(cause, Some(FailCause::MemoryLimit));
        let b = self.task("Second");
        for t in [a, b] {
            held(&self.d, t);
        }
        (a, b)
    }
}

fn held(d: &Arc<Daemon>, t: TaskId) {
    wait_for_reporting(
        "the task to be held",
        120,
        || {
            find(d, |k| match k {
                EventKind::WaitStarted { task, class, .. }
                    if *task == t && class.as_deref() == Some(sp::WAIT_CLASS) =>
                {
                    Some(())
                }
                _ => None,
            })
            .is_some()
        },
        || describe_task(d, t),
    );
}

fn open_problems(d: &Arc<Daemon>) -> Vec<sp::Problem> {
    sp::book(d, "scratch")
        .problems
        .into_iter()
        .filter(|p| p.status == sp::Status::Open)
        .collect()
}

#[test]
fn two_unrelated_tasks_over_the_limit_open_one_problem_and_hold_the_rest() {
    let m = Many::start(HELD_RUN, "new-$$");
    let (a, b) = m.two_held();
    let problems = open_problems(&m.d);
    assert_eq!(problems.len(), 1, "{problems:#?}");
    let p = &problems[0];
    let tasks: Vec<u64> = p.tasks.iter().map(|(t, _)| *t).collect();
    assert!(tasks.contains(&a.0) && tasks.contains(&b.0), "{tasks:?}");
    says_what_happened(&p.reason);
    let text = p.text("scratch");
    assert!(text.contains("limit:scratch:pictures"), "{text}");
    let fix = p.fix.expect("one fix task");
    let title = sp::title(sp::Kind::Limit, "pictures");
    let filed: Vec<u64> =
        m.d.world()
            .unwrap()
            .tasks
            .values()
            .filter(|t| t.title == title)
            .map(|t| t.id.0)
            .collect();
    assert_eq!(filed, [fix]);

    let c = m.task("Third");
    held(&m.d, c);
    assert!(!m.ran().contains(&c.0.to_string()), "{:?}", m.ran());
    assert_eq!(open_problems(&m.d).len(), 1);
}

#[test]
fn two_tasks_sharing_a_changed_file_are_not_a_machine_problem() {
    let m = Many::start(HELD_RUN, "new");
    for title in ["First", "Second"] {
        let t = m.task(title);
        let (reason, cause) = failure(&m.d, t);
        says_what_happened(&reason);
        assert_eq!(cause, Some(FailCause::MemoryLimit), "{reason}");
    }
    assert!(sp::book(&m.d, "scratch").problems.is_empty());
    assert_eq!(m.ran().len(), 2, "no run at the base");
}

#[test]
fn a_base_run_that_passes_is_not_a_machine_problem() {
    let m = Many::start(CHANGE_RUN, "new-$$");
    for title in ["First", "Second"] {
        let t = m.task(title);
        let (reason, cause) = failure(&m.d, t);
        says_what_happened(&reason);
        assert_eq!(cause, Some(FailCause::MemoryLimit), "{reason}");
    }
    let book = sp::book(&m.d, "scratch");
    assert!(book.problems.is_empty(), "{book:#?}");
    assert_eq!(book.refuted.len(), 1);
    assert_eq!(m.ran().len(), 3, "the two tasks and one run at the base");
}

#[test]
fn the_holds_end_when_the_problem_does() {
    let m = Many::start(HELD_RUN, "new-$$");
    let (a, b) = m.two_held();
    // The owner raises the limit, and the suite then fits.
    std::fs::write(m.dir.path().join("fixed"), "").unwrap();
    let def = Many::def(m.dir.path(), 100_000);
    m.s.push_files(&[(".mason/mason.toml", &def)], "a higher limit");
    for t in [a, b] {
        wait_for_reporting(
            "the test step to pass",
            120,
            || steps_run(&m.d, t).iter().any(|s| s == "land"),
            || describe_task(&m.d, t),
        );
    }
    assert!(open_problems(&m.d).is_empty());
}

#[test]
fn the_holds_expire_after_the_maximum() {
    let m = Many::start(HELD_RUN, "new-$$");
    let (a, b) = m.two_held();
    let opened = open_problems(&m.d)[0].opened_ms;
    sp::pass_at(&m.d, opened + sp::HOLD_MAX_MS);
    for t in [a, b] {
        wait_for_reporting(
            "the held task to fail",
            120,
            || task_of(&m.d, t).state == State::Failed,
            || describe_task(&m.d, t),
        );
        let task = task_of(&m.d, t);
        assert_eq!(task.failure_cause, Some(FailCause::MemoryLimit));
        says_what_happened(&task.failure.unwrap());
    }
    assert!(open_problems(&m.d).is_empty());
}
