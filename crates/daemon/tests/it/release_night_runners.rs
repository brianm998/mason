// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4295 (decision 4201): the night starts a release only when its runners are likely to
//! be free. The rig of `release_night`; the account's jobs are what the test tells the broker.

use crate::release_auto::{rig_with, sync, DAY, HOUR, MIN, T};
use crate::release_night::{restart, second_project, window};
use crate::support::release_fake::Scenario;
use mason_adapter_api::release_provider::RanJob;
use mason_core::*;
use mason_daemon::config::ReleaseWindowMode as Mode;
use mason_daemon::release_night::runners;
use mason_daemon::sched::OtherJobs;

const NIGHT: &str = r#"
[schedule.night]
kind = "release"
at = "02:30"

[schedule.full]
kind = "ci"
workflow = "full.yml"
run_name = "Full"
when_quiet = "240h"
max_macos_runners = 3
"#;

/// `n` macOS jobs that ran at once.
fn macos(n: u32) -> Vec<RanJob> {
    (0..n)
        .map(|_| RanJob {
            labels: vec!["macos-15".into()],
            started_ms: 1_000,
            ended_ms: 2_000,
        })
        .collect()
}

/// The account allows 20 jobs, 5 of them on macOS.
fn limits(t: &T) {
    for (name, n) in [
        ("gha", 20),
        ("gha_ceiling", 20),
        ("gha-macos", 5),
        ("gha_macos_ceiling", 5),
    ] {
        t.w.d.broker.set_limit(name, n).unwrap();
    }
}

/// The account's other jobs as read at `at`: `n` of them, all on macOS.
fn account(t: &T, n: u32, at: u64) {
    t.w.d.broker.set_other_jobs(OtherJobs {
        gha_running: n,
        macos_running: n,
        read_at_ms: at,
        ..Default::default()
    });
}

/// A rig with one ticket landed.
fn rig() -> T {
    let t = rig_with(NIGHT, &["night"], &window(Mode::On));
    crate::release_night::ticket(&t, 1);
    limits(&t);
    t
}

/// As `rig`, with a second project `other` that goes first.
fn two() -> T {
    let mut t = rig();
    second_project(&t);
    restart(&mut t, &|c| {
        c.release_window.mode = Mode::On;
        c.release_window.priority.insert("other".into(), 2);
    });
    sync(&t.w);
    limits(&t);
    t
}

fn needs(t: &T, project: &str, n: u32) {
    runners::keep(&t.w.d, project, "scratch", 1, &macos(n));
}

fn built(t: &T) -> Vec<String> {
    let name = |r: &BuildRecord| t.w.d.project(r.project).unwrap().id.clone();
    t.records().iter().map(name).collect()
}

#[test]
fn a_release_waits_for_macos_runners_and_starts_when_they_free_up() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    t.fake.script_jobs(macos(2));
    let req = mason_daemon::releases::commands::StartReq {
        project: "scratch".into(),
        ..Default::default()
    };
    mason_daemon::releases::commands::start(&t.w.d, &req).expect("started");
    t.until(1, ReleaseOutcome::Ready);
    crate::release_night::ticket(&t, 2);
    // The real clock stamped that build, maybe after 23:00, when tonight's window opens: look
    // on the next night, so that it is never one of tonight's builds.
    let at = t.opens() + DAY;
    account(&t, 4, at);
    t.night_tick(at);
    assert_eq!(t.records().len(), 1);
    assert_eq!(
        t.night_train("scratch/scratch").why,
        "It waits for macOS runners: 4 of 5 in use, needs 2."
    );
    account(&t, 0, at + MIN);
    t.night_tick(at + MIN);
    t.until(2, ReleaseOutcome::Ready);
    // The first build's jobs were asked for once; the second's on the look after it ended.
    t.night_tick(at + 2 * MIN);
    t.night_tick(at + 3 * MIN);
    assert_eq!(t.fake.ran_jobs_asked(), 2);
}

#[test]
fn a_release_that_fits_goes_ahead_of_one_that_does_not() {
    let t = two();
    t.fake.script(Scenario::Running);
    needs(&t, "other", 2);
    needs(&t, "scratch", 1);
    let at = t.opens();
    account(&t, 4, at);
    t.night_tick(at);
    assert_eq!(built(&t), ["scratch"]);
    assert!(
        t.night_train("other/scratch")
            .why
            .contains("macOS runners: 4 of 5 in use, needs 2"),
        "{}",
        t.night_train("other/scratch").why
    );
}

#[test]
fn a_shortage_at_the_last_safe_start_carries_over_and_fails_nothing() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    needs(&t, "scratch", 2);
    let at = t.opens();
    // The window ends at 05:00 and a build of unknown length takes an hour.
    let last = t.t0 + 4 * HOUR;
    for now in [at, last] {
        account(&t, 4, now);
        t.night_tick(now);
    }
    let seen = t.night_train("scratch/scratch");
    assert!(
        seen.why.starts_with("It is carried to the next night"),
        "{}",
        seen.why
    );
    assert_eq!((seen.started_at, seen.build), (None, None));
    assert!(t.records().is_empty(), "no build, so none failed");
    account(&t, 0, at + DAY);
    t.night_tick(at + DAY);
    t.until(1, ReleaseOutcome::Ready);
}

#[test]
fn the_full_ci_share_counts_as_used() {
    let t = rig();
    t.fake.script(Scenario::Ready);
    needs(&t, "scratch", 4);
    let at = t.opens();
    // Started with at most 10 runners, 3 of them macOS; none of its jobs runs yet.
    t.w.d.broker.note_full_run("scratch/full", 10, at);
    account(&t, 0, at);
    t.night_tick(at);
    assert!(t.records().is_empty());
    assert_eq!(
        t.night_train("scratch/scratch").why,
        "It waits for macOS runners: 3 of 5 in use, needs 4."
    );
    t.w.d.broker.end_full_run("scratch/full");
    t.night_tick(at + MIN);
    t.until(1, ReleaseOutcome::Ready);
}

#[test]
fn unknown_counts_start_one_release_only() {
    let t = two();
    t.fake.script(Scenario::Running);
    needs(&t, "other", 1);
    needs(&t, "scratch", 1);
    let at = t.opens();
    // Read 11 minutes ago.
    account(&t, 0, at - 11 * MIN);
    t.night_tick(at);
    t.night_tick(at + MIN);
    assert_eq!(built(&t), ["other"]);
    let why = t.night_train("scratch/scratch").why;
    assert!(why.contains("runner counts are unknown"), "{why}");
    assert!(t.line().contains("one release at a time"), "{}", t.line());
    // Read now, there is room for the second beside it.
    account(&t, 1, at + 2 * MIN);
    t.night_tick(at + 2 * MIN);
    assert_eq!(built(&t).len(), 2);
}
