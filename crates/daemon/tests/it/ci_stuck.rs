// SPDX-License-Identifier: GPL-3.0-or-later

//! s1043 (decision 1036): a batch whose CI stays pending with the same jobs raises a `landing`
//! alert that names the batch and the running job, and clears it when the run turns green or
//! red. The scripted CI is held by a file; nothing here asserts how long anything took.
//!
//! s1470 (decision 1460): a run none of whose jobs gets a runner is cancelled and dispatched
//! again, once per batch; running jobs are never cancelled.

use crate::support;
use std::path::Path;
use support::lw::*;
use support::*;

fn world(release: &Path) -> W {
    let toml = "mode = \"direct-ci\"\nwindow = \"30s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
    let release = release.to_path_buf();
    world_with(
        toml,
        &move |_| {
            let status = format!(
                "if [ -f '{r}' ]; then cat '{r}'; else echo pending; echo 'running: trd (windows-2022)'; echo 'queued: 2'; fi",
                r = release.display()
            );
            format!(
                "diagnose = true\n[ci]\nkind = \"command\"\ntrigger = \"echo $MASON_SHA\"\nstatus = \"{}\"\npoll_s = 1\ntimeout_s = 120\nstuck_after = \"1s\"\n",
                q(&status)
            )
        },
        &[],
    )
}

fn stuck_alert(w: &W) -> Option<String> {
    mason_daemon::attention::alerts_now(&w.d)
        .into_iter()
        .find(|(k, kind, _)| k.contains("ci-stuck") && kind == "landing")
        .map(|(_, _, t)| t)
}

fn run(verdict: &str) {
    let dir = tempfile::tempdir().unwrap();
    let release = dir.path().join("release");
    let w = world(&release);
    let _t = w.task("slow CI", &[("x/ok.txt", "1")]);
    let mut text = String::new();
    wait_for("the stuck alert", 90, || {
        stuck_alert(&w).is_some_and(|t| {
            text = t;
            true
        })
    });
    assert!(text.contains("trd (windows-2022)"), "{text}");
    assert!(text.contains("2 queued"), "{text}");
    assert!(text.contains("mason landing"), "{text}");
    std::fs::write(&release, format!("{verdict}\n")).unwrap();
    wait_for("the alert to clear", 90, || stuck_alert(&w).is_none());
}

#[test]
fn a_pending_run_that_does_not_change_raises_an_alert_cleared_by_green() {
    run("green");
}

#[test]
fn the_alert_is_cleared_when_the_run_turns_red() {
    run("red");
}

/// A `direct-ci` world whose scripted CI writes down every trigger, poll and cancel. `status`
/// is a shell command; `$t` in it is how many times CI has been triggered, and a `release` file in
/// the directory replaces its answer.
fn counted(dir: &Path, status: &str) -> W {
    let toml = "mode = \"direct-ci\"\nwindow = \"30s\"\nmax_size = 1\nmax_fold = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";
    let dir = dir.display().to_string();
    let status = status.to_string();
    world_with(
        toml,
        &move |_| {
            let trigger = format!("echo $MASON_REF >> '{dir}/triggers'; echo $MASON_SHA");
            let cancel = format!("echo $MASON_REF >> '{dir}/cancels'; echo 1");
            let status = format!(
                "echo >> '{dir}/polls'; if [ -f '{dir}/release' ]; then cat '{dir}/release'; else t=$(($(wc -l < '{dir}/triggers'))); {status}; fi"
            );
            format!(
                "diagnose = true\n[ci]\nkind = \"command\"\ntrigger = \"{}\"\nstatus = \"{}\"\ncancel = \"{}\"\npoll_s = 1\ntimeout_s = 120\nstuck_after = \"1s\"\n",
                q(&trigger),
                q(&status),
                q(&cancel)
            )
        },
        &[],
    )
}

fn lines(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn finished_note(w: &W) -> String {
    let batch = || {
        w.d.store
            .batches(Some("scratch"), 50)
            .unwrap()
            .into_iter()
            .find(|b| b.id == 1 && b.finished_at.is_some())
    };
    wait_for("the batch to finish", 90, || batch().is_some());
    batch().unwrap().note
}

const NO_RUNNER: &str = "echo pending; echo 'queued: 6'";

#[test]
fn a_run_with_no_runner_is_dispatched_again_once_and_the_batch_lands() {
    let dir = tempfile::tempdir().unwrap();
    let w = counted(
        dir.path(),
        &format!("if [ $t -lt 2 ]; then {NO_RUNNER}; else echo green; fi"),
    );
    let t = w.task("no runner", &[("x/ok.txt", "1")]);
    wait_for("the task to land", 90, || w.landed(t));
    let note = finished_note(&w);
    assert!(
        note.contains("re-dispatched once as mason/ci/scratch-b1-")
            && note.contains("for want of a runner"),
        "{note}"
    );
    assert!(note.contains("1 run cancelled"), "{note}");
    let triggers = lines(&dir.path().join("triggers"));
    assert_eq!(triggers.len(), 2, "{triggers:?}");
    assert_ne!(triggers[0], triggers[1], "a new ref");
    // One cancel: the starved run's.
    assert_eq!(lines(&dir.path().join("cancels")), triggers[..1]);
    assert!(stuck_alert(&w).is_none());
    wait_for("both refs to be removed", 60, || {
        w.d.store.open_refs("scratch").unwrap().is_empty()
    });
    let left = sh(&w.s.origin, &["branch", "--list", "mason/ci/*"]);
    assert!(left.trim().is_empty(), "{left}");
}

#[test]
fn a_second_run_with_no_runner_is_left_to_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let w = counted(dir.path(), NO_RUNNER);
    let t = w.task("never a runner", &[("x/ok.txt", "1")]);
    let triggers = dir.path().join("triggers");
    let mut keys: Vec<String> = Vec::new();
    wait_for("the re-dispatch", 90, || {
        keys.extend(
            mason_daemon::attention::alerts_now(&w.d)
                .into_iter()
                .filter(|(k, _, _)| k.contains("ci-stuck"))
                .map(|(k, _, _)| k),
        );
        lines(&triggers).len() >= 2
    });
    let mut alert = (String::new(), String::new());
    wait_for("the alert of the second stall", 90, || {
        mason_daemon::attention::alerts_now(&w.d)
            .into_iter()
            .find(|(k, kind, _)| k.ends_with(":ci-stuck-outside:b1") && kind == "landing")
            .is_some_and(|(k, _, text)| {
                alert = (k, text);
                true
            })
    });
    // The first stall raised nothing: the only alert is the one no diagnosis reads.
    assert!(
        !keys.iter().any(|k| k.ends_with(":ci-stuck:b1")),
        "{keys:?}"
    );
    assert!(alert.0.ends_with(":ci-stuck-outside:b1"), "{alert:?}");
    assert!(alert.1.contains("6 queued, no runner yet"), "{alert:?}");
    assert!(alert.1.contains("outside the code"), "{alert:?}");
    // Several more polls, each past the limit again: still one cancel and two triggers.
    let polls = dir.path().join("polls");
    let seen = lines(&polls).len();
    wait_for("three more polls", 90, || lines(&polls).len() >= seen + 3);
    assert_eq!(lines(&dir.path().join("triggers")).len(), 2);
    assert_eq!(lines(&dir.path().join("cancels")).len(), 1);
    assert!(stuck_alert(&w).is_some(), "the alert stays");
    std::fs::write(dir.path().join("release"), "green\n").unwrap();
    wait_for("the task to land", 90, || w.landed(t));
    wait_for("the alert to clear", 90, || stuck_alert(&w).is_none());
    assert!(finished_note(&w).contains("for want of a runner"));
}

#[test]
fn running_jobs_that_say_nothing_are_not_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let w = counted(
        dir.path(),
        "echo pending; echo 'running: trd (windows-2022)'; echo 'queued: 2'",
    );
    let t = w.task("silent job", &[("x/ok.txt", "1")]);
    wait_for("the stuck alert", 90, || stuck_alert(&w).is_some());
    assert_eq!(lines(&dir.path().join("triggers")).len(), 1);
    assert!(lines(&dir.path().join("cancels")).is_empty());
    std::fs::write(dir.path().join("release"), "green\n").unwrap();
    wait_for("the task to land", 90, || w.landed(t));
    assert!(!finished_note(&w).contains("re-dispatched"));
}

/// s1610 (decision 1600): a run that shows no job at all is dispatched again once; a second
/// one raises the outside alert, which no diagnosis reads.
#[test]
fn a_run_with_no_job_is_dispatched_again_once_then_left_to_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let w = counted(dir.path(), "echo pending");
    let t = w.task("never started", &[("x/ok.txt", "1")]);
    let mut alert = (String::new(), String::new());
    wait_for("the outside alert", 90, || {
        mason_daemon::attention::alerts_now(&w.d)
            .into_iter()
            .find(|(k, _, _)| k.contains("ci-stuck"))
            .is_some_and(|(k, _, text)| {
                alert = (k, text);
                true
            })
    });
    assert!(alert.0.ends_with(":ci-stuck-outside:b1"), "{alert:?}");
    assert!(alert.1.contains("CI never started"), "{alert:?}");
    assert_eq!(lines(&dir.path().join("triggers")).len(), 2);
    std::fs::write(dir.path().join("release"), "green\n").unwrap();
    wait_for("the task to land", 90, || w.landed(t));
    let note = finished_note(&w);
    assert!(
        note.contains("re-dispatched once as mason/ci/scratch-b1-")
            && note.contains("for want of a job"),
        "{note}"
    );
}

/// Two jobs finished, one queued: the run is not "starved", but it waits for a runner.
const LAST_JOB_QUEUED: &str = "echo pending; echo 'done: 2'; echo 'queued: 1'";

fn diagnoses(w: &W) -> usize {
    w.d.store.diagnoses(None).unwrap().len()
}

/// #1656: a last job queued behind a full macOS pool raises the outside alert naming the pool,
/// starts no diagnosis, dispatches nothing again, and the batch lands when the job runs.
#[test]
fn a_last_job_queued_behind_a_full_macos_pool_waits_with_no_diagnosis() {
    let dir = tempfile::tempdir().unwrap();
    let w = counted(dir.path(), LAST_JOB_QUEUED);
    w.d.broker.set_other_jobs(mason_daemon::sched::OtherJobs {
        gha_running: 4,
        macos_running: 4,
        label: "star pr-gate 4 running".into(),
        ..Default::default()
    });
    let t = w.task("macOS busy", &[("x/ok.txt", "1")]);
    let mut alert = (String::new(), String::new());
    wait_for("the outside alert", 90, || {
        mason_daemon::attention::alerts_now(&w.d)
            .into_iter()
            .find(|(k, _, _)| k.contains("ci-stuck"))
            .is_some_and(|(k, _, text)| {
                alert = (k, text);
                true
            })
    });
    assert!(alert.0.ends_with(":ci-stuck-outside:b1"), "{alert:?}");
    assert!(
        alert
            .1
            .contains("waiting for a GitHub macOS runner: 4 of 4 in use"),
        "{alert:?}"
    );
    let polls = dir.path().join("polls");
    let seen = lines(&polls).len();
    wait_for("three more polls", 90, || lines(&polls).len() >= seen + 3);
    assert_eq!(lines(&dir.path().join("triggers")).len(), 1);
    assert!(lines(&dir.path().join("cancels")).is_empty());
    assert_eq!(diagnoses(&w), 0);
    std::fs::write(dir.path().join("release"), "green\n").unwrap();
    wait_for("the task to land", 90, || w.landed(t));
    wait_for("the alert to clear", 90, || stuck_alert(&w).is_none());
    assert_eq!(diagnoses(&w), 0);
    assert!(!finished_note(&w).contains("re-dispatched"));
}

/// With room in the pools the same run is dispatched again once.
#[test]
fn a_last_job_queued_with_a_free_pool_is_dispatched_again_once() {
    let dir = tempfile::tempdir().unwrap();
    let w = counted(
        dir.path(),
        &format!("if [ $t -lt 2 ]; then {LAST_JOB_QUEUED}; else echo green; fi"),
    );
    let t = w.task("free pool", &[("x/ok.txt", "1")]);
    wait_for("the task to land", 90, || w.landed(t));
    assert!(finished_note(&w).contains("re-dispatched once as mason/ci/scratch-b1-"));
    assert_eq!(lines(&dir.path().join("triggers")).len(), 2);
    assert_eq!(lines(&dir.path().join("cancels")).len(), 1);
}
