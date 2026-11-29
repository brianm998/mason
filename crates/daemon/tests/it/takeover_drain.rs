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

#[test]
fn a_takeover_waits_for_running_landing_batches_and_holds_new_ones() {
    let (w, rel) = blocked_world();
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    running(&w);
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain(&d));
    wait_for("the update to say it waits", 60, || {
        phase(&w) == "waiting for landing"
    });
    assert!(
        log(&w).contains("waiting for 1 batch: scratch #"),
        "{}",
        log(&w)
    );
    // A task that arrives now stays queued: no batch starts for it.
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    let p = pid(&w);
    wait_for("the second task to queue", 60, || {
        w.d.landing().queued(p).contains(&t2)
    });
    assert!(w.d.landing().draining());
    assert_eq!(w.d.landing().running_batches(p), 1);
    assert_eq!(w.d.store.batches(Some("scratch"), 10).unwrap().len(), 1);
    // The batch finishes; only then does the wait end.
    release(&rel);
    waiter.join().unwrap();
    assert!(w.d.landing().busy_projects().is_empty());
    wait_for("the first task to land", 90, || w.landed(t1));
    assert!(
        w.d.landing().queued(p).contains(&t2),
        "t2 must still be queued"
    );
    assert!(!w.landed(t2));
    // Landing resumes when the drain is let go; the queued task loses nothing.
    w.d.landing().set_draining(false);
    wait_for("the queued task to land", 90, || w.landed(t2));
}

#[test]
fn a_takeover_past_its_cap_names_the_batches_it_abandons() {
    let (w, rel) = blocked_world();
    let _t1 = w.task("one", &[("x/one.txt", "1")]);
    running(&w);
    update::drain_within(&w.d, Duration::ZERO);
    let id = w.d.store.batches(Some("scratch"), 10).unwrap()[0].id;
    let l = log(&w);
    assert!(
        l.contains("taking over anyway") && l.contains(&format!("scratch #{id}")),
        "{l}"
    );
    assert_eq!(phase(&w), "taking over");
    release(&rel);
    w.d.landing().set_draining(false);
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

#[test]
fn update_now_stops_the_wait_and_names_the_batches_it_abandons() {
    let (w, rel) = blocked_world();
    let _t1 = w.task("one", &[("x/one.txt", "1")]);
    running(&w);
    // Nothing waits yet: refused with a reason.
    assert!(update::update_now(&w.d)
        .unwrap_err()
        .contains("no update is waiting"));
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    wait_for("the update to say it waits", 60, || {
        phase(&w) == "waiting for landing"
    });
    // Still waiting: the flag is unset, so the wait does not end.
    assert!(!waiter.is_finished());
    let (text, button, confirm) = update::wait_view(&w.d.update_status.lock().unwrap(), true);
    assert!(text.contains("scratch #"), "{text}");
    assert_eq!(button, "Update now");
    assert!(
        confirm.contains("scratch #") && confirm.contains("tasks #"),
        "{confirm}"
    );
    update::update_now(&w.d).unwrap();
    waiter.join().unwrap();
    let id = w.d.store.batches(Some("scratch"), 10).unwrap()[0].id;
    let l = log(&w);
    assert!(
        l.contains("chose Update now") && l.contains(&format!("scratch #{id}")),
        "{l}"
    );
    assert_eq!(phase(&w), "taking over");
    release(&rel);
    w.d.landing().set_draining(false);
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
    fake_check(&w, "marmot");
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    waits(&w);
    assert!(
        log(&w).contains("waiting for 1 check: #1291 check (exit-scripts, marmot,"),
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
    fake_check(&w, "GitHub");
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    waits(&w);
    let (_, button, confirm) = update::wait_view(&w.d.update_status.lock().unwrap(), true);
    assert_eq!(button, "Update now");
    assert!(
        confirm.contains("#1291 check (exit-scripts, GitHub,"),
        "{confirm}"
    );
    update::update_now(&w.d).unwrap();
    waiter.join().unwrap();
    let l = log(&w);
    assert!(
        l.contains("chose Update now") && l.contains("#1291 check (exit-scripts, GitHub,"),
        "{l}"
    );
    assert_eq!(phase(&w), "taking over");
    w.d.landing().set_draining(false);
}

#[test]
fn a_takeover_past_its_cap_names_the_running_check() {
    let w = plain_world();
    fake_check(&w, "here");
    update::drain_within(&w.d, Duration::ZERO);
    let l = log(&w);
    assert!(
        l.contains("taking over anyway") && l.contains("#1291 check (exit-scripts, here,"),
        "{l}"
    );
    w.d.landing().set_draining(false);
}

#[test]
fn a_test_step_suite_in_flight_holds_the_takeover() {
    let w = plain_world();
    w.d.live.begin_suite(55, 9, "unit", "here", 0);
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    waits(&w);
    assert!(log(&w).contains("#55 suite (unit, here,"), "{}", log(&w));
    assert!(!waiter.is_finished());
    w.d.live.leave_suites(55);
    waiter.join().unwrap();
    w.d.landing().set_draining(false);
}

#[test]
fn a_check_on_a_node_holds_the_takeover() {
    let w = plain_world();
    fake_check(&w, "node:marmot");
    let d = w.d.clone();
    let waiter = std::thread::spawn(move || update::drain_within(&d, Duration::from_secs(3600)));
    waits(&w);
    assert!(log(&w).contains("node:marmot"), "{}", log(&w));
    w.d.live.leave(Kind::Check, 1291, 7);
    waiter.join().unwrap();
    w.d.landing().set_draining(false);
}
