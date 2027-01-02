// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Tasks that failed, or sat, for a reason that was not theirs go on without the owner
//! (decision 4802). Nothing here asserts how long anything took.

use crate::support;
use mason_core::*;
use mason_daemon::never_polled::{unstarted_pass, NO_RUN_MS, NO_RUN_REASON};
use mason_daemon::suiteproblem as sp;
use mason_daemon::Daemon;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use support::*;

/// A suite of one test. A `hang-once` file blocks it the first time only, and `hang-always`
/// every time, naming `slow` as running and (`KILLED slow`) as failed, and failing it again
/// when it is rerun alone. A `bad` file fails `bad` before the block.
const CUT_RUN: &str = r#"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
hung() { [ -e hang-always ] || [ -e hang-once ]; }
if [ "$1" = rerun ]; then
  shift
  rc=0
  for t in "$@"; do
    if { [ "$t" = slow ] && hung; } || { [ "$t" = bad ] && [ -e bad ]; }; then
      echo "KILLED $t"; rc=1
    else echo "test $t ... ok"; fi
  done
  exit $rc
fi
if [ -e bad ]; then echo "test bad ... FAILED"; echo "KILLED bad"; fi
if [ -e hang-always ] || { [ -e hang-once ] && [ ! -e "$log.hung" ]; }; then
  touch "$log.hung"
  echo "test slow has been running for over 60 seconds"
  echo "KILLED slow"
  exec sleep 600
fi
echo "test slow ... ok"
"#;

fn cut_definition(log: &Path) -> String {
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
suites = ["unit"]
on_red = "develop"
max_rounds = 3
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.unit]
command = "sh run.sh {log} whole"
rerun = "sh run.sh {log} rerun {{tests}}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^KILLED (.+)$'
min_tests = 1
level = "unit"
timeout = "5s"
"#,
        log = log.display()
    )
}

struct Cut {
    _s: Scratch,
    d: Arc<Daemon>,
    t: TaskId,
    log: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl Cut {
    /// A task whose change adds `files`.
    fn start(files: &str) -> Cut {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("ran");
        let change = format!(
            "touch {files} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"
        );
        let s = Scratch::new(
            "false",
            json!({"steps": {"develop": [[
                {"sh": change},
                {"call": {"tool": "submit_change", "args": {"summary": "c", "head": "$HEAD"}}}
            ]]}}),
        );
        let def = cut_definition(&log);
        s.push_files(&[(".mason/mason.toml", &def), ("run.sh", CUT_RUN)], "setup");
        let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
        let t = file_task_as(&d, "Cut off", "Do it.", true, TrustSource::Owner, false);
        Cut {
            _s: s,
            d,
            t,
            log,
            _dir: dir,
        }
    }

    fn sent_back(&self) -> Option<String> {
        events(&self.d).into_iter().find_map(|k| match k {
            EventKind::SentBack { task, reason, .. } if task == self.t => Some(reason),
            _ => None,
        })
    }

    fn whole_runs(&self) -> usize {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == "whole")
            .count()
    }
}

fn events(d: &Arc<Daemon>) -> Vec<EventKind> {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .into_iter()
        .map(|e| e.event.kind)
        .collect()
}

#[test]
fn a_test_still_running_at_the_cut_is_not_a_red_round() {
    let c = Cut::start("hang-once");
    wait_state(&c.d, c.t, State::Landed, 240);
    assert!(c.sent_back().is_none(), "{:?}", c.sent_back());
    assert_eq!(c.whole_runs(), 2, "the rest ran once more");
}

#[test]
fn a_test_that_failed_before_the_cut_is_still_red() {
    let c = Cut::start("bad hang-always");
    wait_for("the task to go back to develop", 240, || {
        c.sent_back().is_some()
    });
    assert_eq!(c.whole_runs(), 1, "not rerun as unfinished");
}

/// Names a test and runs until it is stopped.
const HUNGRY: &str = r#"#!/bin/sh
if [ -f "$1" ]; then echo "test pictures::every_pixel ... ok"; exit 0; fi
echo "test pictures::every_pixel ... "
while :; do sleep 0.2; done
"#;

#[test]
fn a_memory_limit_under_an_open_suite_problem_waits_and_retries() {
    let dir = tempfile::tempdir().unwrap();
    let fixed = dir.path().join("fixed");
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [[
            {"sh": "echo x > new-$$ && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
            {"call": {"tool": "submit_change", "args": {"summary": "c", "head": "$HEAD"}}}
        ]]}}),
    );
    let def = cut_definition(&dir.path().join("ran"))
        .replace(
            &format!("sh run.sh {} whole", dir.path().join("ran").display()),
            &format!("sh run.sh {}", fixed.display()),
        )
        .replace("timeout = \"5s\"", "timeout = \"10m\"\nmemory_limit_mb = 1")
        .replace(
            "fail_regex = '^KILLED (.+)$'",
            "fail_regex = '^test (.+) \\.\\.\\. FAILED$'",
        );
    s.push_files(&[(".mason/mason.toml", &def), ("run.sh", HUNGRY)], "setup");
    let d = s.start_with(|c| c.base_red_poll = Duration::from_millis(200));
    let task = |title: &str| file_task_as(&d, title, "Do it.", true, TrustSource::Owner, false);
    let held = |t: TaskId| {
        wait_for("the task to be held", 120, || {
            events(&d).iter().any(|k| {
                matches!(k, EventKind::WaitStarted { task, class, .. }
                    if *task == t && class.as_deref() == Some(sp::WAIT_CLASS))
            })
        });
    };
    // Alone it fails; the second, unrelated one finds the base stopping too, opens the problem,
    // and the first is retried to wait for it.
    let a = task("First");
    wait_state(&d, a, State::Failed, 120);
    assert_eq!(
        task_of(&d, a).failure_cause,
        Some(FailCause::MemoryLimit),
        "{:?}",
        task_of(&d, a).failure
    );
    let b = task("Second");
    held(a);
    held(b);
    let reasons = d.store.auto_retry_reasons_since(a.0, 0).unwrap();
    assert_eq!(reasons, [sp::RETRY_REASON]);
    // The problem ends, and both run the step again.
    std::fs::write(&fixed, "").unwrap();
    let raised = def.replace("memory_limit_mb = 1", "memory_limit_mb = 100000");
    s.push_files(&[(".mason/mason.toml", &raised)], "a higher limit");
    for t in [a, b] {
        wait_state(&d, t, State::Landed, 240);
    }
}

#[test]
fn a_tampered_batch_retries_the_members_that_did_not_write_the_file() {
    let dir = tempfile::tempdir().unwrap();
    // The first run after `one.txt` is in the tree writes it, once.
    let run = format!(
        "#!/bin/sh\nif [ -f one.txt ] && [ ! -e {m} ]; then touch {m}; echo more >> one.txt; fi\necho 1..1\necho ok 1 - x\n",
        m = dir.path().join("wrote").display()
    );
    let def = r#"schema = 1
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

[suite.tree]
command = "sh run.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let w = lw::world(
        "window = \"5s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"tree\"]\n",
        &[(".mason/mason.toml", def), ("run.sh", &run)],
    );
    // Both branches exist before either task enters landing, so one batch holds both.
    let file = |title: &str, name: &str| {
        let t = file_task_as(&w.d, title, "x", true, TrustSource::Owner, false);
        w.branch_for(t, title, &[(name, "x\n")]);
        t
    };
    let writer = file("Writer", "one.txt");
    let other = file("Other", "two.txt");
    w.to_landing(writer);
    w.to_landing(other);
    for t in [writer, other] {
        wait_state(&w.d, t, State::Failed, 120);
    }
    let cause = |t| task_of(&w.d, t).failure_cause;
    assert_eq!(cause(writer), Some(FailCause::Tampered));
    assert_eq!(cause(other), Some(FailCause::LandingService));
    // The automatic retry takes up the one, and leaves the writer to the owner.
    assert!(mason_daemon::autoretry::pending(
        &w.d,
        &task_of(&w.d, other)
    ));
    assert!(!mason_daemon::autoretry::pending(
        &w.d,
        &task_of(&w.d, writer)
    ));

    // Alone in its batch, and with no file of its own changed, a task still fails.
    assert!(mason_daemon::landing::tampered_bystanders(
        &[" M one.txt".into()],
        &[(1, Some(vec!["two.txt".into()]))]
    )
    .is_empty());
}

#[test]
fn a_task_in_testing_with_no_run_starts_its_test_step_again() {
    let gate = tempfile::tempdir().unwrap();
    let cmd = format!(
        "while [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.05; done; test -f hello.txt",
        gate.path().join("go").display(),
        owner = std::process::id()
    );
    let s = Scratch::new(&cmd, happy_script());
    let d = s.start();
    let t = file_task(&d, "held in test");
    wait_for("the test step", 60, || state_of(&d, t) == State::Testing);
    let run = d.world().unwrap().open_run(t).unwrap();
    // The world as it would be with the run lost.
    let mut w = (*d.world().unwrap()).clone();
    let mut open = w.open_runs().clone();
    open.remove(&t);
    w.restore(w.counters(), open);
    let now = mason_daemon::daemon::now_ms();
    assert!(unstarted_pass(&d, &w, now).is_empty(), "not yet 30 minutes");
    let later = now + NO_RUN_MS + 60_000;
    assert_eq!(unstarted_pass(&d, &w, later), vec![t.0]);
    wait_for("the step to run again", 60, || {
        d.world().unwrap().open_run(t).is_some_and(|r| r != run)
    });
    assert_eq!(
        d.store.auto_retry_reasons_since(t.0, 0).unwrap(),
        [NO_RUN_REASON]
    );
    std::fs::write(gate.path().join("go"), "").unwrap();
}
