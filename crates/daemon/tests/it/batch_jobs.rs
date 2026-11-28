// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 1329: a task sent back for a red CI job of its landing batch has that job run on its
//! own commit in its next test step, and it is held out of landing while the job is red. The fake
//! CI's `integration` job is red when the commit holds a file `red.integration`. Nothing here
//! asserts how long anything took.

use crate::support;
use mason_daemon::batch_jobs::{self, Proof};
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
    let r = batch_jobs::prove(&w.d, &p, &dir, id, &jobs(), &|_| {});
    assert!(matches!(r, Proof::Red(_)), "{r:?}");
    // A job the red CI did not name is not the one proved.
    let other = batch_jobs::prove(&w.d, &p, &dir, id, &["lint".to_string()], &|_| {});
    assert!(matches!(other, Proof::Green(_)), "{other:?}");
    std::fs::remove_file(dir.join("red.integration")).unwrap();
    commit(&dir, "fixes it");
    let r = batch_jobs::prove(&w.d, &p, &dir, id, &jobs(), &|_| {});
    assert!(matches!(r, Proof::Green(_)), "{r:?}");
    assert_eq!(triggers(&log), 3);
}

#[test]
fn a_task_sent_back_for_a_ci_job_is_held_out_of_landing_while_the_job_is_red() {
    let (w, log) = world(true);
    let t = w.task_at(
        "still red",
        &[("x/red.integration", "x")],
        |w, t| batch_jobs::record(&w.d.task_dir(t), &jobs()),
        "test",
        mason_core::State::Testing,
    );
    wait_for("the CI to run for the test step", 120, || {
        triggers(&log) >= 1
    });
    wait_for("the task to leave testing", 120, || {
        state_of(&w.d, t) != mason_core::State::Testing
    });
    assert!(!w.landed(t));
    assert!(!w.on_main("x/red.integration"));
    assert_eq!(batch_jobs::owed(&w.d.task_dir(t)), jobs(), "still owed");
}

#[test]
fn a_green_job_is_proved_once_and_the_task_lands() {
    let (w, log) = world(true);
    let t = w.task_at(
        "fixed",
        &[("x/ok.txt", "1")],
        |w, t| batch_jobs::record(&w.d.task_dir(t), &jobs()),
        "test",
        mason_core::State::Testing,
    );
    wait_for("it to land", 180, || w.landed(t));
    assert!(w.on_main("x/ok.txt"));
    assert!(
        batch_jobs::owed(&w.d.task_dir(t)).is_empty(),
        "a green proof is not carried"
    );
    assert!(triggers(&log) >= 1);
}
