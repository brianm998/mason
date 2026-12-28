// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 1329: a task sent back for a red CI job of its landing batch has that job run on its
//! own commit in its next test step, and it is held out of landing while the job is red. The fake
//! CI's `integration` job is red when the commit holds a file `red.integration`. Nothing here
//! asserts how long anything took.

use crate::support;
use mason_core::*;
use mason_daemon::batch_jobs::{self, Proof};
use serde_json::json;
use std::path::PathBuf;
use support::lw::*;
use support::*;

const TOML: &str = "mode = \"direct-ci\"\nwindow = \"3s\"\nmax_size = 2\nmax_fold = 4\n";

fn world(with_test_step: bool) -> (W, PathBuf) {
    let log = std::sync::Mutex::new(PathBuf::new());
    let w = world_full(
        TOML,
        &|s| {
            let (trigger, status, l) = ci_scripts(s.root.path(), &s.origin);
            *log.lock().unwrap() = l;
            format!(
                "[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\npoll_s = 1\ntimeout_s = 120\n",
                q(&trigger),
                q(&status)
            )
        },
        &[],
        "true",
        with_test_step,
    );
    let l = log.lock().unwrap().clone();
    (w, l)
}

fn triggers(log: &std::path::Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |t| t.lines().count())
}

fn jobs() -> Vec<String> {
    vec!["integration".to_string()]
}

fn commit(dir: &std::path::Path, msg: &str) {
    sh(dir, &["add", "-A"]);
    sh(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            msg,
        ],
    );
}

#[test]
fn a_job_that_is_red_then_fixed_is_red_then_green_on_the_same_branch() {
    let (w, log) = world(false);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let p = w.d.project(pid).cloned().unwrap();
    let dir = w.s.root.path().join("proof");
    retry_git(&w.s.repo, &["fetch", "-q", "origin"]);
    add_worktree(&w.s.repo, "mason/scratch/proof", &dir);
    std::fs::write(dir.join("red.integration"), "x").unwrap();
    commit(&dir, "breaks the job");
    let id = mason_core::TaskId(77);
    let r = batch_jobs::prove(&w.d, &p, &dir, id, &jobs(), "check", &|_| {});
    assert!(matches!(r, Proof::Red(_)), "{r:?}");
    // A job the red CI did not name is not the one proved.
    let other = batch_jobs::prove(&w.d, &p, &dir, id, &["lint".to_string()], "check", &|_| {});
    assert!(matches!(other, Proof::Green(_)), "{other:?}");
    std::fs::remove_file(dir.join("red.integration")).unwrap();
    commit(&dir, "fixes it");
    let r = batch_jobs::prove(&w.d, &p, &dir, id, &jobs(), "check", &|_| {});
    assert!(matches!(r, Proof::Green(_)), "{r:?}");
    assert_eq!(triggers(&log), 3);
}

const DEFINITION: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1, test-suite = 1 }
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#;

/// The suite is green; the fake CI's `integration` job (`sh checks.sh integration`) is red when
/// the commit holds `red.integration`.
const CHECKS: &str = "#!/bin/sh\nif [ \"$1\" = integration ]; then [ -f red.integration ] && exit 1; exit 0; fi\necho \"1..4\"\necho \"ok 1 - a\"\necho \"ok 2 - b\"\necho \"ok 3 - c\"\necho \"ok 4 - d\"\n";

/// A task whose develop step commits `file` (after a pause, so the test can write down the job
/// the task was sent back for before its test step starts); then its test step runs.
fn start(file: &str) -> (Scratch, std::sync::Arc<mason_daemon::Daemon>, PathBuf) {
    let log = std::sync::Mutex::new(PathBuf::new());
    let ci = |s: &Scratch| {
        let (trigger, status, l) = ci_scripts(s.root.path(), &s.origin);
        *log.lock().unwrap() = l;
        format!(
            "[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\npoll_s = 1\ntimeout_s = 300\n",
            q(&trigger),
            q(&status)
        )
    };
    let (s, d) = start_ci(file, &ci, |_| {});
    let l = log.lock().unwrap().clone();
    (s, d, l)
}

/// [`start`] with the project's `[ci]` section and the daemon's settings given.
fn start_ci(
    file: &str,
    ci: &dyn Fn(&Scratch) -> String,
    tune: impl FnOnce(&mut mason_daemon::config::DaemonConfig),
) -> (Scratch, std::sync::Arc<mason_daemon::Daemon>) {
    let s = Scratch::new(
        "true",
        json!({"steps": {"develop": [[
            {"sh": format!(
                "sleep 3; echo x > {file} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"
            )},
            {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
        ]]}}),
    );
    let section = ci(&s);
    s.write_project("scratch", "true", &section);
    s.push_files(
        &[(".mason/mason.toml", DEFINITION), ("checks.sh", CHECKS)],
        "project setup",
    );
    let d = s.start_with(|c| {
        c.env_retry = std::time::Duration::from_millis(200);
        tune(c);
    });
    (s, d)
}

fn file_it(d: &std::sync::Arc<mason_daemon::Daemon>) -> TaskId {
    let t = file_task_as(
        d,
        "Fix the job",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    batch_jobs::record(&d.task_dir(t), &jobs());
    t
}

#[test]
fn a_task_sent_back_for_a_ci_job_is_held_out_of_landing_while_the_job_is_red() {
    let (_s, d, log) = start("red.integration");
    let t = file_it(&d);
    wait_for("the CI to run for the test step", 300, || {
        triggers(&log) >= 1
    });
    wait_for("the task to leave testing", 300, || {
        state_of(&d, t) != State::Testing
    });
    assert_ne!(state_of(&d, t), State::Landed);
    assert_eq!(batch_jobs::owed(&d.task_dir(t)), jobs(), "still owed");
}

#[test]
fn a_green_job_is_proved_once_and_the_task_lands() {
    let (_s, d, log) = start("ok.txt");
    let t = file_it(&d);
    wait_state(&d, t, State::Landed, 300);
    assert!(triggers(&log) >= 1);
    assert!(
        batch_jobs::owed(&d.task_dir(t)).is_empty(),
        "a green proof is not carried"
    );
}

#[test]
fn a_pending_ci_proof_is_an_open_run_and_is_not_restarted_as_silent() {
    let gate = tempfile::tempdir().unwrap();
    let go = gate.path().join("go");
    // A CI that answers `pending` until the gate file is there.
    let status = format!(
        "if [ -f '{}' ]; then echo green; else echo pending; fi",
        go.display()
    );
    let ci = format!(
        "[ci]\nkind = \"command\"\ntrigger = \"echo $MASON_SHA\"\nstatus = \"{}\"\npoll_s = 1\ntimeout_s = 600\n",
        q(&status)
    );
    let (_s, d) = start_ci("ok.txt", &|_| ci.clone(), |c| {
        // Short, so the driven clock passes both while the last poll is still fresh.
        c.health.limits.stuck_min_ms = 60_000;
        c.health.limits.host_silent_ms = 60_000;
    });
    let t = file_it(&d);
    let hosts = d.cfg.hosts_dir();
    let runs = || mason_daemon::remote_runs::of_task(&hosts, t.0);
    wait_for("the CI proof to be a polled open run", 300, || {
        runs().iter().any(|r| r.polled_ms.is_some())
    });
    assert_eq!(runs()[0].kind, "test step");
    let w = d.world().unwrap();
    let run = w.open_run(t);
    let late = mason_daemon::daemon::now_ms() + 120_000;
    assert!(mason_daemon::never_polled::silent_pass(&d, &w, late).is_empty());
    assert_eq!(d.world().unwrap().open_run(t), run);
    std::fs::write(&go, "").unwrap();
    wait_state(&d, t, State::Landed, 300);
    assert!(runs().is_empty(), "the entry is finished with the proof");
}
