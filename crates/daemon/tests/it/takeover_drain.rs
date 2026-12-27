// SPDX-License-Identifier: GPL-3.0-or-later

//! s184: a self-update waits for running landing batches instead of abandoning them. The
//! drain is exercised in the test process (a real `exec` would replace the test binary):
//! a batch is held in its verify phase by a suite that blocks on a file the test controls,
//! and every wait here is on store state, queue state or the update status, never on time.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::update;
use std::path::Path;
use std::time::Duration;
use support::lw::*;
use support::orphans::blocking_loop;
use support::*;

const LANDING: &str = "window = \"0s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// A world whose integration suite blocks until `release` exists (or the scratch root or this test process is gone).
fn blocked_world() -> (W, std::path::PathBuf) {
    let w = world(LANDING, &[]);
    let release = w.s.root.path().join("release");
    let script = format!(
        "#!/bin/sh\necho 1..1\n{wait}\necho 'ok 1 - integration'\n",
        wait = blocking_loop(w.s.root.path(), &release, std::process::id(), "0.1"),
    );
    w.s.push_files(&[("checks.sh", &script)], "blocking suite");
    (w, release)
}

fn pid(w: &W) -> ProjectId {
    w.d.project_id_by_name("scratch").unwrap()
}

fn running(w: &W) {
    let p = pid(w);
    wait_for("a batch to run", 90, || {
        w.d.landing().running_batches(p) == 1
    });
}

fn release(f: &Path) {
    std::fs::write(f, "").unwrap();
}

fn phase(w: &W) -> String {
    w.d.update_status.lock().unwrap().phase.clone()
}

fn log(w: &W) -> String {
    w.d.update_status.lock().unwrap().log.join("\n")
}

/// #2033: a batch in its first verification is reopened by the new daemon, so the takeover does
/// not wait for it and landing goes on forming and running batches while it drains.
#[test]
fn a_takeover_does_not_wait_for_a_batch_verifying_and_new_batches_go_on() {
    let (w, rel) = blocked_world();
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    running(&w);
    let p = pid(&w);
    // Nothing is waited for: the drain ends at once, with the batch still running.
    update::drain(&w.d);
    assert_eq!(w.d.landing().running_batches(p), 1);
    assert!(
        !log(&w).contains("waiting for"),
        "the takeover waited: {}",
        log(&w)
    );
    // The flag stays set until the takeover is over; landing is not held meanwhile.
    assert!(w.d.landing().draining());
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    release(&rel);
    wait_for("both tasks to land while the drain is set", 120, || {
        w.landed(t1) && w.landed(t2)
    });
    w.d.landing().set_draining(false);
}

/// Not a test of its own: exit script s675 runs it with `s675_hold` in the test config and kills it
/// with SIGKILL while the blocking world is live. Without the key it does nothing.
#[test]
fn a_held_world_waits_to_be_killed() {
    if mason_daemon::testcfg::get("s675_hold").is_none() {
        return;
    }
    let (w, _never) = blocked_world();
    w.task("one", &[("x/one.txt", "1")]);
    running(&w);
    // Ends a run whose script lost it; the script kills it long before.
    std::thread::sleep(Duration::from_secs(1800));
}

#[test]
fn a_failed_takeover_lets_landing_resume() {
    let w = world(LANDING, &[]);
    w.d.landing().set_draining(true);
    let t = w.task("one", &[("x/one.txt", "1")]);
    let p = pid(&w);
    wait_for("the task to queue", 60, || {
        w.d.landing().queued(p).contains(&t)
    });
    assert!(w.d.store.batches(Some("scratch"), 10).unwrap().is_empty());
    // No runtime of that name exists, so the exec fails and take_over returns.
    let why = update::drain_and_take_over(&w.d, "0123456789abcdef", false);
    assert!(!why.is_empty());
    assert!(!w.d.landing().draining());
    wait_for("the queued task to land", 90, || w.landed(t));
}

// ---- #1329: running checks and test-step suites hold the takeover too ------------------------
//
// The checks are fakes registered the way `run_check` and the test step register theirs
// (`Daemon::live`); each wait ends by hand (the check leaving), never by time.

use mason_daemon::livework::{Kind, Live};

fn plain_world() -> W {
    world(LANDING, &[])
}

fn waits(w: &W) {
    wait_for("the update to say it waits", 60, || {
        phase(w) == "waiting for landing"
    });
}

fn fake_check(w: &W, place: &str) {
    w.d.live.enter_check(1291, 7, "exit-scripts", 0);
    w.d.live.begin_check(1291, 7, place, 0);
}

#[test]
fn a_takeover_waits_for_a_running_check_and_status_names_it() {
    let w = plain_world();
    fake_check(&w, "");
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    waits(&w);
    assert!(
        log(&w).contains("waiting for 1 check: #1291 check (exit-scripts,"),
        "{}",
        log(&w)
    );
    assert!(!waiter.is_finished());
    let s = w.d.update_status.lock().unwrap().clone();
    assert_eq!(s.wait.unwrap().checks.len(), 1);
    // The check finishes and reports; only then does the takeover go.
    w.d.live.leave(Kind::Check, 1291, 7);
    waiter.join().unwrap();
    assert!(w.d.update_status.lock().unwrap().wait.is_none());
    w.d.landing().set_draining(false);
}

#[test]
fn a_check_that_has_not_begun_does_not_hold_the_takeover() {
    let w = plain_world();
    w.d.live.enter_check(1291, 7, "full", 0);
    update::drain_within(&w.d, Duration::ZERO);
    assert!(!log(&w).contains("abandons"), "{}", log(&w));
    w.d.landing().set_draining(false);
}

#[test]
fn a_new_check_waits_at_the_door_while_draining_and_goes_when_it_ends() {
    let w = plain_world();
    w.d.landing().set_draining(true);
    let d = w.d.clone();
    let door = std::thread::spawn(move || Live::hold_new(&|| d.landing().draining(), &|| true));
    assert!(!door.is_finished());
    assert!(w.d.live.running().is_empty());
    w.d.landing().set_draining(false);
    assert!(door.join().unwrap());
}

#[test]
fn update_now_goes_at_once_and_names_the_dropped_check() {
    let w = plain_world();
    fake_check(&w, "");
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    waits(&w);
    let (_, button, confirm) = update::wait_view(&w.d.update_status.lock().unwrap(), true);
    assert_eq!(button, "Update now");
    assert!(confirm.contains("#1291 check (exit-scripts,"), "{confirm}");
    update::update_now(&w.d).unwrap();
    waiter.join().unwrap();
    let l = log(&w);
    assert!(
        l.contains("chose Update now") && l.contains("#1291 check (exit-scripts,"),
        "{l}"
    );
    assert_eq!(phase(&w), "taking over");
    w.d.landing().set_draining(false);
}

#[test]
fn a_takeover_past_its_cap_names_the_running_check() {
    let w = plain_world();
    fake_check(&w, "");
    update::drain_within(&w.d, Duration::ZERO);
    let l = log(&w);
    assert!(
        l.contains("taking over anyway") && l.contains("#1291 check (exit-scripts,"),
        "{l}"
    );
    w.d.landing().set_draining(false);
}

#[test]
fn a_test_step_suite_in_flight_holds_the_takeover() {
    let w = plain_world();
    w.d.live.begin_suite(55, 9, "unit", "", 0);
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    waits(&w);
    assert!(log(&w).contains("#55 suite (unit,"), "{}", log(&w));
    assert!(!waiter.is_finished());
    w.d.live.leave_suites(55);
    waiter.join().unwrap();
    w.d.landing().set_draining(false);
}

// The name is kept for the known-red gate; since #1915 a run on a node survives a takeover, so
// it no longer holds it.
#[test]
fn a_check_on_a_node_holds_the_takeover() {
    let w = plain_world();
    fake_check(&w, "node:marmot");
    update::drain_within(&w.d, Duration::ZERO);
    let l = log(&w);
    assert!(
        !l.contains("waiting for") && !l.contains("taking over anyway"),
        "{l}"
    );
    w.d.landing().set_draining(false);
}
