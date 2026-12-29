// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Decision 2939: a trusted run neither reruns nor runs at the base a failure the known-red
//! ledger already holds (unexpired, `base` source, the same first error). A failure whose first
//! error differs from the ledger's, or that the ledger does not hold, is rerun and judged as
//! before. Every claim is read from the fake runner's call log, never from a clock.

use crate::support;
use mason_core::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use support::lw::*;
use support::*;

const KNOWN: &str = "known::red";
const ERR: &str = "error: the same first error";

fn def() -> String {
    r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
rerun = "sh rerun.sh {tests}"
parser = "tap"
min_tests = 1
level = "unit"
"#
    .into()
}

/// The runner: logs a line per call to `log`, then fails `known::red` with `err`.
fn runner(log: &Path, err: &str) -> (String, String) {
    let body = format!(
        "echo '1..2'\necho 'ok 1 - other::stable'\necho 'not ok 2 - {KNOWN}'\necho '---- {KNOWN} stdout ----'\necho '{err}'\nexit 1\n"
    );
    let first = format!(
        "#!/bin/sh\necho \"first $PWD\" >> '{}'\n{body}",
        log.display()
    );
    let rerun = format!(
        "#!/bin/sh\necho \"rerun $* in $PWD\" >> '{}'\n{body}",
        log.display()
    );
    (first, rerun)
}

fn calls(log: &Path, kind: &str) -> usize {
    std::fs::read_to_string(log).map_or(0, |t| t.lines().filter(|l| l.starts_with(kind)).count())
}

/// The reruns whose arguments name `test`.
fn reruns_of(log: &Path, test: &str) -> usize {
    std::fs::read_to_string(log).map_or(0, |t| {
        t.lines()
            .filter(|l| l.starts_with("rerun") && l.contains(test))
            .count()
    })
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A daemon with one task-step project whose runner fails `known::red` with `err`, and a ledger
/// holding `held` for it as `(test, first error)`.
fn task_world(
    err: &str,
    held: &[(&str, &str)],
) -> (Scratch, Arc<mason_daemon::Daemon>, TaskId, PathBuf) {
    task_world_with(err, held, &[])
}

/// `task_world`, where the entries named in `own` have the filed task itself as their fix.
fn task_world_with(
    err: &str,
    held: &[(&str, &str)],
    own: &[&str],
) -> (Scratch, Arc<mason_daemon::Daemon>, TaskId, PathBuf) {
    let commit = serde_json::json!([
        {"sh": "echo x > u.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm u"},
        {"call": {"tool": "submit_change", "args": {"summary": "u", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", serde_json::json!({"steps": {"develop": [commit]}}));
    let log = s.root.path().join("calls");
    let (first, rerun) = runner(&log, err);
    s.push_files(
        &[
            (".mason/mason.toml", &def()),
            ("checks.sh", &first),
            ("rerun.sh", &rerun),
        ],
        "project setup",
    );
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.auto_retry_delays = vec![];
    });
    let t0 = now();
    // The task's id is known only once it is filed: file it first, paused from running ahead.
    for (test, e) in held {
        d.store
            .ledger_seen_red_with(
                "checks",
                test,
                "base",
                "0123456789abcdef",
                t0,
                e,
                "scratch",
                t0 + mason_store::KNOWN_RED_TTL_MS,
            )
            .unwrap();
        d.store.ledger_set_fix("checks", test, 4242).unwrap();
    }
    // Task id 0 is "no task" to the ledger: a proposed placeholder (it never runs) takes it.
    if !own.is_empty() {
        let pid = d.project_id_by_name("scratch").unwrap();
        d.emit(EventKind::TaskFiled {
            project: pid,
            title: "placeholder".into(),
            body: "never runs".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: true,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    }
    let t = file_task_as(&d, "Own", "Please do it.", true, TrustSource::Owner, false);
    assert!(own.is_empty() || t.0 != 0);
    // The develop step runs before the test step: the fix is set in time.
    for test in own {
        d.store.ledger_set_fix("checks", test, t.0).unwrap();
    }
    (s, d, t, log)
}

#[test]
fn a_task_failure_the_ledger_holds_is_not_rerun_and_runs_nothing_at_the_base() {
    let (_s, d, t, log) = task_world(ERR, &[(KNOWN, ERR)]);
    wait_state(&d, t, State::Landed, 180);
    assert_eq!(calls(&log, "first"), 1, "the step ran once");
    assert_eq!(calls(&log, "rerun"), 0, "no rerun and no base run");
    let (_, note) = d.store.closing(t.0).unwrap().expect("a closing note");
    assert!(
        note.contains("known-red ledger"),
        "the note says why: {note}"
    );
    assert!(
        note.contains("fix task #4242"),
        "the note names the fix: {note}"
    );
}

#[test]
fn a_task_failure_with_a_different_first_error_than_the_ledger_is_rerun() {
    let (_s, d, t, log) = task_world(ERR, &[(KNOWN, "error: an older, other error")]);
    wait_for("the rerun", 180, || calls(&log, "rerun") > 0);
    assert_eq!(calls(&log, "first"), 1);
    // The ledger did not excuse it: nothing says so.
    let notes = format!("{:?}", d.store.read_since(0, 100_000).unwrap());
    assert!(
        !notes.contains("Excused by the known-red ledger"),
        "{notes}"
    );
    let _ = t;
}

#[test]
fn a_failure_not_in_the_ledger_is_rerun_as_before() {
    let (_s, d, _t, log) = task_world(ERR, &[("other::held", ERR)]);
    wait_for("the rerun", 180, || calls(&log, "rerun") > 0);
    assert_eq!(calls(&log, "first"), 1);
    let notes = format!("{:?}", d.store.read_since(0, 100_000).unwrap());
    assert!(
        !notes.contains("Excused by the known-red ledger"),
        "{notes}"
    );
}

#[test]
fn a_fix_tasks_own_ledger_red_is_rerun_and_not_excused() {
    let (_s, d, t, log) = task_world_with(ERR, &[(KNOWN, ERR)], &[KNOWN]);
    wait_for("the rerun", 180, || calls(&log, "rerun") > 0);
    // The step goes red and back to development; it is not excused as a base red.
    wait_for_reporting(
        "the send-back",
        180,
        || {
            d.store
                .read_since(0, 100_000)
                .unwrap()
                .iter()
                .any(|e| matches!(&e.event.kind, EventKind::SentBack { task, .. } if *task == t))
        },
        || {
            format!(
                "{}\ncalls:\n{}",
                describe_task(&d, t),
                std::fs::read_to_string(&log).unwrap_or_default()
            )
        },
    );
    assert_ne!(state_of(&d, t), State::Landed);
    if let Some((_, note)) = d.store.closing(t.0).unwrap() {
        assert!(!note.contains("known-red ledger"), "{note}");
    }
}

#[test]
fn another_tasks_ledger_red_is_still_excused_in_a_fix_task() {
    // `mine::red` is this task's own fix; `known::red`, which fails, is another task's.
    let (_s, d, t, log) =
        task_world_with(ERR, &[(KNOWN, ERR), ("mine::red", ERR)], &[("mine::red")]);
    wait_state(&d, t, State::Landed, 180);
    // Landing this fix owes `mine::red` a re-run, on its own thread: it may or may not have logged
    // yet. Only `known::red` must never be re-run.
    assert_eq!(reruns_of(&log, KNOWN), 0, "known::red is not rerun");
    let (_, note) = d.store.closing(t.0).unwrap().expect("a closing note");
    assert!(note.contains("fix task #4242"), "{note}");
}

const TOML: &str =
    "window = \"2s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

#[test]
fn a_landing_failure_the_ledger_holds_is_not_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("calls");
    let body = format!(
        "names=$(find . -name 'red.*' -not -path './.git/*' | sed 's|.*/red[.]||' | sort)\n\
         bad=0; i=0\nfor n in $names; do\n  i=$((i + 1)); echo \"not ok $i - $n\"; echo \"---- $n stdout ----\"; echo '{ERR}'; bad=1\ndone\n\
         if [ $bad -eq 0 ]; then echo 'ok 1 - fine'; echo '1..1'; exit 0; fi\necho \"1..$i\"\nexit 1\n"
    );
    let checks = format!(
        "#!/bin/sh\nshift\necho \"first\" >> '{}'\n{body}",
        log.display()
    );
    let rerun = format!(
        "#!/bin/sh\necho \"rerun $*\" >> '{}'\nexec sh checks.sh integration\n",
        log.display()
    );
    let w = world_rerun(TOML, &[("checks.sh", &checks), ("rerun.sh", &rerun)]);
    let t0 = now();
    w.d.store
        .ledger_seen_red_with(
            "integration",
            "t_base",
            "base",
            "0123456789abcdef",
            t0,
            ERR,
            "scratch",
            t0 + mason_store::KNOWN_RED_TTL_MS,
        )
        .unwrap();
    let a = w.task("one", &[("x/red.t_base", "red on develop")]);
    let b = w.task("two", &[("x/two.txt", "2")]);
    wait_for_reporting(
        "both to land",
        240,
        || w.landed(a) && w.landed(b),
        || {
            format!(
                "a: {:?} b: {:?}\ncalls:\n{}",
                w.sent_back(a),
                w.sent_back(b),
                std::fs::read_to_string(&log).unwrap_or_default()
            )
        },
    );
    assert!(calls(&log, "first") >= 1);
    assert_eq!(calls(&log, "rerun"), 0, "the ledger's red was not rerun");
}
