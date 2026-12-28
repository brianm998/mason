// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2390: a red is not closed as not-red when its base answer is missing, or when it is the
//! change's own test that passed one rerun. A base run that never finishes fails the step
//! outside the code; an own test must pass repeated reruns to count as flaky; a flake on the
//! change that made the test flaky never counts toward an automatic quarantine.

use crate::support;
use mason_core::*;
use mason_daemon::autoquarantine::{consider, own_title};
use mason_daemon::daemon::now_ms;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const DAY: u64 = 86_400_000;

fn def(rerun: &str) -> String {
    format!(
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
rerun = "{rerun}"
parser = "tap"
min_tests = 1
level = "unit"
"#
    )
}

/// A world with one task whose change adds `own_mod.rs` and `u.txt`. `checks.sh` is `body`;
/// `$RUNS` in it is the file that gets a line per run.
fn world(body: &str, rerun_sh: &str) -> (Scratch, Arc<mason_daemon::Daemon>, TaskId, PathBuf) {
    let commit = serde_json::json!([
        {"sh": "echo x > own_mod.rs && echo x > u.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm u"},
        {"call": {"tool": "submit_change", "args": {"summary": "u", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", serde_json::json!({"steps": {"develop": [commit]}}));
    let runs = s.root.path().join("runs");
    let script = format!(
        "#!/bin/sh\necho run >> '{}'\n{}",
        runs.display(),
        body.replace("$RUNS", &format!("'{}'", runs.display()))
    );
    s.push_files(
        &[
            (".mason/mason.toml", &def("sh rerun.sh {tests}")),
            ("checks.sh", &script),
            (
                "rerun.sh",
                &rerun_sh.replace("$RUNS", &format!("'{}'", runs.display())),
            ),
        ],
        "project setup",
    );
    // No recovery session: the fake agent gives no verdict, and the ladder would then send a
    // failed task back to develop while a test reads it.
    s.write_project("scratch", "false", "diagnose = false");
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.auto_retry_delays = vec![];
    });
    let t = file_task_as(&d, "Own", "Please do it.", true, TrustSource::Owner, false);
    (s, d, t, runs)
}

fn count(runs: &Path) -> usize {
    std::fs::read_to_string(runs).map_or(0, |t| t.lines().count())
}

fn sent_back(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> bool {
    d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .any(|e| matches!(&e.event.kind, EventKind::SentBack { task, .. } if *task == t))
}

/// The suite's second and later runs go through `rerun.sh`: the same script as the first,
/// counted in `$RUNS`, failing `own_mod::racy` on the runs in `fail_on`.
fn racy(fail_on: &str) -> String {
    format!(
        "n=$(wc -l < $RUNS | tr -d ' ')\necho '1..2'\necho 'ok 1 - other::stable'\n\
         for k in {fail_on}; do if [ \"$n\" = \"$k\" ]; then echo 'not ok 2 - own_mod::racy'; exit 1; fi; done\n\
         echo 'ok 2 - own_mod::racy'\n"
    )
}

#[test]
fn an_own_new_test_that_fails_passes_once_and_fails_again_ends_red() {
    // Runs: 1 fails, 2 (the single rerun) passes, 3 (a further rerun) fails again.
    let body = racy("1 3");
    let rerun = format!("echo run >> $RUNS\n{}", racy("1 3"));
    let (_s, d, t, _runs) = world(&body, &rerun);
    wait_for("the red to go back to development", 120, || {
        sent_back(&d, t)
    });
    assert_ne!(state_of(&d, t), State::Landed);
    assert!(
        d.store.flaky_since(0).unwrap().is_empty(),
        "an own test that failed a further rerun is not logged as a flake"
    );
}

#[test]
fn an_own_test_that_passes_every_further_rerun_is_flaky_and_recorded_as_own() {
    let body = racy("1");
    let rerun = format!("echo run >> $RUNS\n{}", racy("1"));
    let (_s, d, t, runs) = world(&body, &rerun);
    wait_state(&d, t, State::Landed, 120);
    // The run, the single rerun, and five more.
    assert_eq!(count(&runs), 7);
    // Recorded, but as the change's own: it counts toward no quarantine.
    assert_eq!(d.store.flaky_since(0).unwrap().len(), 1);
    assert!(d.store.flaky_tasks_since(0).unwrap().is_empty());
    assert_eq!(d.store.own_flaky_since(0).unwrap().len(), 1);
}

/// A world whose suite is the exit runner (by its command's name). `runner` is a shell script; `$n`
/// in it counts the runs, this one included, and each run logs what it was asked for. The change
/// adds `u.txt` and `scripts/exit/<id>.sh` for each of `added`; `s90` is older. Only `s91` is the
/// task's reserved number, so a world that is to land adds no other.
fn exit_world(
    added: &[&str],
    runner: &str,
) -> (Scratch, Arc<mason_daemon::Daemon>, TaskId, PathBuf) {
    let scripts: String = added
        .iter()
        .map(|id| format!("echo x > scripts/exit/{id}.sh && "))
        .collect();
    let write = format!("mkdir -p scripts/exit && {scripts}echo x > u.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm u");
    let commit = serde_json::json!([
        {"sh": write},
        {"call": {"tool": "submit_change", "args": {"summary": "u", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", serde_json::json!({"steps": {"develop": [commit]}}));
    let runs = s.root.path().join("runs");
    let script = format!(
        "#!/bin/sh\necho \"asked $MASON_EXIT_ONLY\" >> '{0}'\nn=$(wc -l < '{0}' | tr -d ' ')\n{runner}",
        runs.display(),
    );
    let def = def("unused")
        .replace("[suite.checks]", "[suite.exit]")
        .replace("suites = [\"checks\"]", "suites = [\"exit\"]");
    let def = def
        .replace(
            "command = \"sh checks.sh\"\nrerun = \"unused\"\nparser = \"tap\"",
            "command = \"sh run-changed-exit-scripts.sh\"\nparser = \"regex\"\npass_regex = '^PASS (.+)$'\nfail_regex = '^FAIL (.+)$'",
        );
    s.push_files(
        &[
            (".mason/mason.toml", &def),
            ("run-changed-exit-scripts.sh", &script),
            ("scripts/exit/s90.sh", "x\n"),
        ],
        "project setup",
    );
    s.write_project("scratch", "false", "diagnose = false");
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.auto_retry_delays = vec![];
    });
    // The names a run at the base recorded, as a project that has run the suite there holds.
    let base = std::process::Command::new("git")
        .args(["rev-parse", "main"])
        .current_dir(&s.origin)
        .output()
        .unwrap();
    let base = String::from_utf8(base.stdout).unwrap();
    d.store
        .put_baseline(base.trim(), "exit", &[], &["s90".into()], 1, now_ms())
        .unwrap();
    let t = file_task_as(&d, "Own", "Please do it.", true, TrustSource::Owner, false);
    (s, d, t, runs)
}

const UNRUN: &str = "echo 'FAIL s90 (not run: out of time; run the check again to continue)'";

#[test]
fn a_script_that_first_runs_in_the_rerun_and_passes_is_not_run_again() {
    let (_s, d, t, runs) = exit_world(
        &["s91"],
        &format!("echo 'PASS s91'\nif [ $n = 1 ]; then {UNRUN}; exit 1; fi\necho 'PASS s90'\n"),
    );
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(count(&runs), 2);
    assert!(d.store.flaky_since(0).unwrap().is_empty());
    assert!(d.store.own_flaky_since(0).unwrap().is_empty());
}

#[test]
fn a_script_that_first_runs_in_the_rerun_and_fails_is_red() {
    // At the base, where `u.txt` is absent, it passes.
    let (_s, d, t, _runs) = exit_world(
        &["s91"],
        &format!(
            "echo 'PASS s91'\nif [ ! -f u.txt ]; then echo 'PASS s90'; exit 0; fi\n\
         case \"$MASON_EXIT_ONLY\" in *s90*) echo 'FAIL s90';; *) {UNRUN};; esac\nexit 1\n"
        ),
    );
    wait_for("the red to go back to development", 120, || {
        sent_back(&d, t)
    });
    assert_ne!(state_of(&d, t), State::Landed);
    assert!(d.store.flaky_since(0).unwrap().is_empty());
}

#[test]
fn an_old_script_with_a_note_after_its_id_keeps_the_single_rerun() {
    let (_s, d, t, runs) = exit_world(
        &["s91"],
        "echo 'PASS s91'\nif [ $n = 1 ]; then echo 'FAIL s90 (over 900 s)'; exit 1; fi\necho 'PASS s90'\n",
    );
    wait_state(&d, t, State::Landed, 120);
    assert_eq!(count(&runs), 2);
    assert!(d.store.own_flaky_since(0).unwrap().is_empty());
}

#[test]
fn new_scripts_get_every_further_rerun_and_a_failed_one_is_not_asked_again() {
    // Both fail, both pass the single rerun, s91 fails the first further one.
    let (_s, d, t, runs) = exit_world(
        &["s91", "s92"],
        "case $n in 1) echo 'FAIL s91'; echo 'FAIL s92'; exit 1;; \
         3) echo 'FAIL s91'; echo 'PASS s92'; exit 1;; esac\n\
         echo 'PASS s91'\necho 'PASS s92'\n",
    );
    wait_for("the red to go back to development", 120, || {
        sent_back(&d, t)
    });
    assert_ne!(state_of(&d, t), State::Landed);
    let asked = std::fs::read_to_string(&runs).unwrap();
    let asked: Vec<&str> = asked.lines().collect();
    // The run, the single rerun and five further ones: s92 is in all five.
    assert!(asked.len() >= 7, "{asked:?}");
    assert!(asked[2].contains("s91.sh"), "{asked:?}");
    for l in &asked[3..7] {
        assert!(l.contains("s92.sh") && !l.contains("s91.sh"), "{asked:?}");
    }
}

#[test]
fn a_base_rerun_that_never_finishes_fails_the_step_outside_the_code() {
    // Red with the task's file in the tree; the rerun names the test there and prints nothing
    // at the base, where `u.txt` is absent.
    let body = "echo '1..2'\necho 'ok 1 - a'\n\
                if [ -f u.txt ]; then echo 'not ok 2 - other::bad'; exit 1; fi\n\
                echo 'ok 2 - other::bad'\n";
    let rerun = "if [ -f u.txt ]; then echo '1..1'; echo 'not ok 1 - other::bad'; fi\nexit 1\n";
    let (_s, d, t, _runs) = world(body, rerun);
    wait_state(&d, t, State::Failed, 120);
    // With no automatic retry, the failure goes to recovery at once. Wait for its decision, so
    // nothing can move the task while it is read below.
    let recoveries = || d.store.recoveries(Some(t.0)).unwrap();
    wait_for("recovery to decide on the failure", 120, || {
        !recoveries().is_empty()
    });
    let decided = recoveries();
    assert!(
        decided.iter().all(|r| r.decision == "waiting"),
        "{decided:?}"
    );
    let task = task_of(&d, t);
    assert_eq!(task.failure_class, Some(FailClass::Outside), "{task:?}");
    let why = task.failure.clone().unwrap_or_default();
    assert!(why.contains("unknown"), "{why}");
    assert!(
        d.store.closing(t.0).unwrap().is_none(),
        "never closed as excused"
    );
    assert_eq!(steps_run(&d, t), vec!["develop", "test"]);
}

#[test]
fn three_tasks_flaking_on_a_test_the_first_one_added_do_not_quarantine_it() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    d.store
        .note_passing("unit", &["added".into()], now_ms())
        .unwrap();
    // Task 1 added it and flaked on its own change; 2, 3 and 4 met the flake afterwards.
    d.store
        .record_flaky("unit", "added", 1, now_ms() - 5 * DAY, true)
        .unwrap();
    for (task, ago) in [(2, 3), (3, 2), (4, 1)] {
        d.store
            .record_flaky("unit", "added", task, now_ms() - ago * DAY, false)
            .unwrap();
    }
    consider(&d, pid, "unit", &["added".into()]);
    assert!(d.store.quarantined(now_ms()).unwrap().is_empty());
    // A person is told instead, once.
    let title = own_title("unit", "added");
    let n = |d: &Arc<mason_daemon::Daemon>| {
        d.world()
            .unwrap()
            .tasks
            .values()
            .filter(|t| t.title == title)
            .count()
    };
    assert_eq!(n(&d), 1);
    consider(&d, pid, "unit", &["added".into()]);
    assert_eq!(n(&d), 1);
}

#[test]
fn own_flakes_are_not_counted_toward_the_three_tasks() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    d.store
        .note_passing("unit", &["t".into()], now_ms())
        .unwrap();
    // Two other tasks, and one more whose row is on its own test: two count, not three.
    d.store
        .record_flaky("unit", "t", 1, now_ms() - 3 * DAY, false)
        .unwrap();
    d.store
        .record_flaky("unit", "t", 2, now_ms() - 2 * DAY, false)
        .unwrap();
    d.store
        .record_flaky("unit", "t", 3, now_ms() - DAY, true)
        .unwrap();
    consider(&d, pid, "unit", &["t".into()]);
    assert!(d.store.quarantined(now_ms()).unwrap().is_empty());
    // A third other task makes three, and the first of them was not own: quarantined.
    d.store
        .record_flaky("unit", "t", 4, now_ms(), false)
        .unwrap();
    consider(&d, pid, "unit", &["t".into()]);
    assert_eq!(d.store.quarantined(now_ms()).unwrap().len(), 1);
}
