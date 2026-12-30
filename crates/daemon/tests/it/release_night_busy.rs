// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 4297 (decision 4469): the night keeps out of the way of a busy pipeline. The rig of
//! `release_night`; a build of unknown length takes an hour, so the last safe start is 04:00.

use crate::release_auto::{DAY, HOUR, MIN, T};
use crate::release_night::{rig, ticket};
use crate::support::release_fake::Scenario;
use crate::support::*;
use mason_core::*;
use mason_daemon::config::ReleaseWindowMode::On;
use mason_daemon::sched::Lease;
use mason_scheduler::{Needs, Rank};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn take(
    d: &Arc<mason_daemon::Daemon>,
    task: u64,
    alive: &dyn Fn() -> bool,
) -> Option<Lease> {
    d.broker
        .acquire(
            TaskId(task),
            &format!("#{task} test"),
            Rank::new(false, 1, 0, task, task, false),
            Needs::of(&[("gha", 1)]),
            alive,
            &mut |_| {},
        )
        .ok()
}

/// One task holds the only GitHub runner and another waits for it, until this is dropped.
struct Waiting {
    wanted: Arc<AtomicBool>,
    waiter: Option<std::thread::JoinHandle<()>>,
    _holder: Lease,
}

impl Waiting {
    fn new(t: &T) -> Waiting {
        let d = &t.w.d;
        d.broker.set_limit("gha", 1).unwrap();
        let holder = take(d, 901, &|| true).expect("the runner is free");
        let wanted = Arc::new(AtomicBool::new(true));
        let (daemon, alive) = (d.clone(), wanted.clone());
        let waiter = std::thread::spawn(move || {
            drop(take(&daemon, 902, &|| alive.load(Ordering::SeqCst)));
        });
        wait_for("a task to wait for a runner", 60, || {
            d.broker.gha_task_waiting() == 1
        });
        Waiting {
            wanted,
            waiter: Some(waiter),
            _holder: holder,
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.wanted.store(false, Ordering::SeqCst);
        // It leaves the queue before the holder gives the runner back.
        if let Some(h) = self.waiter.take() {
            let _ = h.join();
        }
    }
}

/// A landing batch of the project, under test.
fn batch(t: &T) -> u64 {
    let s = &t.w.d.store;
    let id = s.add_batch("scratch", "99", t.t0).unwrap();
    s.add_batch_step(id, "ci", 1, t.t0).unwrap();
    id
}

fn why(t: &T) -> String {
    t.night_train("scratch/scratch").why
}

fn starts(t: &T, now: u64, build: u64) {
    t.fake.script(Scenario::Ready);
    t.night_tick(now);
    t.until(build, ReleaseOutcome::Ready);
}

#[test]
fn waiting_tasks_hold_the_release() {
    let t = rig(On);
    let at = t.opens();
    let waiting = Waiting::new(&t);
    // The look before the window opens counts as the first of the two.
    t.night_tick(at - MIN);
    t.night_tick(at);
    assert!(t.records().is_empty());
    assert_eq!(why(&t), "waits: 1 task needs a GitHub runner");
    drop(waiting);
    starts(&t, at + MIN, 1);
}

#[test]
fn a_batch_under_test_holds_a_build_that_pushes_a_bump() {
    let t = rig(On);
    let at = t.opens();
    let id = batch(&t);
    t.night_tick(at);
    assert!(t.records().is_empty());
    assert_eq!(why(&t), format!("waits: batch #{id} is being tested"));
    t.w.d
        .store
        .set_batch(id, "landed", "99", "", "", "", true, at)
        .unwrap();
    starts(&t, at + MIN, 1);

    // A build pinned behind the tip leaves the base alone, so a batch does not hold it.
    ticket(&t, 2);
    let pinned = t.head();
    ticket(&t, 3);
    let tip = t.head();
    *t.judge.not.lock().unwrap() = vec![(tip.clone(), mason_releases::release_run::Ci::Red)];
    batch(&t);
    starts(&t, at + DAY, 2);
    assert_eq!(t.records().last().unwrap().base_sha, pinned);
    assert_eq!(t.head(), tip);
}

#[test]
fn two_busy_nights_are_skipped_and_the_third_builds() {
    let t = rig(On);
    batch(&t);
    let last_safe = t.t0 + 4 * HOUR;
    for night in [0, 1] {
        let opens = t.opens() + night * DAY;
        t.night_tick(opens);
        assert!(why(&t).starts_with("waits: batch"), "{}", why(&t));
        // Seen twice, a night's skip still counts once.
        for now in [last_safe, last_safe] {
            t.night_tick(now + night * DAY);
            assert!(
                why(&t).starts_with("It is carried to the next night: the pipeline was still busy"),
                "{}",
                why(&t)
            );
        }
        assert!(t.records().is_empty());
    }
    starts(&t, t.opens() + 2 * DAY, 1);
    // The build ended the count: the next night waits again.
    ticket(&t, 2);
    t.night_tick(t.opens() + 3 * DAY);
    assert!(why(&t).starts_with("waits: batch"), "{}", why(&t));
    assert_eq!(t.records().len(), 1);
}

#[test]
fn one_brief_wait_does_not_hold() {
    let t = rig(On);
    let at = t.opens();
    // A wait, gone by the next look, and another one as the window opens.
    let first = Waiting::new(&t);
    t.night_tick(at - 2 * MIN);
    drop(first);
    t.night_tick(at - MIN);
    let _second = Waiting::new(&t);
    starts(&t, at, 1);
}
