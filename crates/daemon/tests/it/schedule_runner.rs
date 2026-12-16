// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2401: a scheduled check waits for the test step's units like pipeline work, kills its whole
//! process group on timeout and removes the checkout only after the group is gone; a recurring
//! job's claim is released when the job unwinds. Nothing here asserts a duration: the test waits
//! for the events it names.

use crate::support::*;
use mason_daemon::schedule;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const DEFINITION: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3
"#;

fn alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

#[test]
fn a_scheduled_check_waits_for_its_units_and_leaves_no_child_after_a_timeout() {
    let out = tempfile::tempdir().unwrap();
    let pidfile = out.path().join("pid");
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        &format!(
            "\n[schedule.nightly]\nkind = \"base-health\"\nevery = \"1d\"\ntimeout_s = 3\n\
             command = {:?}\n",
            format!("sleep 1000 & echo $! > {}; wait", pidfile.display())
        ),
    );
    s.push_files(
        &[(".mason/mason.toml", DEFINITION), ("checks.sh", "true\n")],
        "setup",
    );
    let d = s.start();
    d.broker.declare("test-suite", 1);
    let held = d
        .broker
        .lease_open("another", &BTreeMap::from([("test-suite".to_string(), 1)]));
    assert!(
        d.broker.lease_holds(held),
        "the test's lease holds the unit"
    );
    let pid = d.project_id_by_name("scratch").unwrap();
    let pc = d.project(pid).unwrap().clone();
    let spec = pc
        .schedules()
        .into_iter()
        .find(|s| s.name == "nightly")
        .unwrap();
    let wt = d
        .cfg
        .worktrees_dir()
        .join("schedules")
        .join("scratch-nightly");
    let d2 = d.clone();
    let runner = std::thread::spawn(move || schedule::run_at(&d2, &pc, &spec, 1_800_000_000_000));
    wait_for("the check's checkout", 120, || wt.exists());
    assert!(!pidfile.exists(), "the command ran without its units");
    assert!(d.broker.lease_close(held));
    let said = runner.join().unwrap();
    let child: i32 = std::fs::read_to_string(&pidfile)
        .unwrap_or_else(|e| panic!("the command never ran ({said}): {e}"))
        .trim()
        .parse()
        .unwrap();
    let t0 = Instant::now();
    while alive(child) && t0.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let left = alive(child);
    if left {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(child),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    assert!(!left, "the child outlived the timeout: {said}");
    assert!(!wt.exists(), "the checkout was left behind");
}

#[test]
fn a_job_that_unwinds_releases_its_claim_so_the_schedule_can_run_again() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    assert!(mason_daemon::introspect::claim(&d, "scratch/nightly"));
    assert!(
        !mason_daemon::introspect::claim(&d, "scratch/nightly"),
        "a claimed job is not started twice"
    );
    let (d2, key) = (d.clone(), "scratch/nightly".to_string());
    let r = std::thread::spawn(move || {
        let _claim = mason_daemon::whole_every::ClaimGuard { d: d2, key };
        panic!("the job panicked");
    })
    .join();
    assert!(r.is_err());
    assert!(
        mason_daemon::introspect::claim(&d, "scratch/nightly"),
        "the claim survived the unwind"
    );
}
