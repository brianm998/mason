// SPDX-License-Identifier: GPL-3.0-or-later

//! A flexible runner request is granted a fair share of the free units while others wait, the
//! whole count when the pool is idle; a grant below a suite's minimum gives its unit back while
//! it waits; and a landing run's width counts only the units held below the landing band.
//! Nothing here asserts a duration: each step waits for the state it names.

use crate::support::*;
use mason_core::TaskId;
use mason_daemon::daemon::Daemon;
use mason_daemon::sched::Lease;
use mason_scheduler::{Needs, Rank};
use std::sync::Arc;
use std::time::Duration;

/// A daemon whose `gha` pool has 8 units besides whatever the daemon itself holds; that is the
/// last number, so the tests count from it.
fn world() -> (Scratch, Arc<Daemon>, u32) {
    world_with_resources("")
}

fn world_with_resources(resources: &str) -> (Scratch, Arc<Daemon>, u32) {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    if !resources.is_empty() {
        std::fs::write(s.config_dir.join("resources.toml"), resources).unwrap();
    }
    let d = s.start();
    // No units are kept for landing, so work may take the whole pool.
    d.broker.set_landing_units(0);
    let own = d.broker.used("gha");
    d.broker.set_limit("gha", 8 + own).unwrap();
    (s, d, own)
}

fn take(d: &Daemon, task: u64, label: &str, n: u32, flex: bool) -> Lease {
    let rank = Rank::new(false, 3, 2, task, task, false);
    take_ranked(d, task, rank, label, n, flex)
}

fn take_ranked(d: &Daemon, task: u64, rank: Rank, label: &str, n: u32, flex: bool) -> Lease {
    let mut needs = Needs::of(&[("gha", n)]);
    if flex {
        needs = needs.flexible();
    }
    d.broker
        .acquire(TaskId(task), label, rank, needs, &|| true, &mut |_| {})
        .expect("a lease")
}

/// A flexible request for 8 units on a thread; its lease comes back when granted.
fn ask(d: &Arc<Daemon>, task: u64) -> std::sync::mpsc::Receiver<Lease> {
    let (tx, rx) = std::sync::mpsc::channel();
    let d = d.clone();
    std::thread::spawn(move || {
        let _ = tx.send(take(&d, task, &format!("#{task} check"), 8, true));
    });
    rx
}

fn waiting(d: &Daemon, n: usize) {
    wait_for("the requests queued for runner units", 60, || {
        d.broker.gha_waiting() >= n
    });
}

#[test]
fn a_flexible_grant_gets_a_fair_share_while_others_wait() {
    let (_s, d, _own) = world();
    let full = take(&d, 900, "#900 other", 8, false);
    let a = ask(&d, 1);
    let b = ask(&d, 2);
    waiting(&d, 2);
    drop(full);
    let la = a.recv_timeout(Duration::from_secs(60)).expect("granted");
    let lb = b.recv_timeout(Duration::from_secs(60)).expect("granted");
    // Eight free and two waiting: the first takes half, not all eight; the second the rest.
    assert_eq!(la.granted_runners(), Some(4));
    assert_eq!(lb.granted_runners(), Some(4));
}

#[test]
fn a_flexible_grant_gets_all_its_shards_when_the_pool_is_idle() {
    let (_s, d, _own) = world();
    let l = take(&d, 1, "#1 check", 8, true);
    assert_eq!(l.granted_runners(), Some(8));
}

#[test]
fn a_grant_below_the_minimum_gives_its_unit_back_while_it_waits() {
    let (_s, d, own) = world();
    let other = take(&d, 900, "#900 other", 7, false);
    let lease = take(&d, 1, "#1 check", 8, true);
    assert_eq!(lease.granted_runners(), Some(1));
    let grant = mason_daemon::remote::Grant::of(lease);
    let (tx, rx) = std::sync::mpsc::channel();
    let g = grant.clone();
    // The run needs at least 4: it asks again, which first gives the unit it holds back.
    let h = std::thread::spawn(move || {
        let ok = g.ask_again(mason_daemon::remote::units_for("ubuntu-latest", 4), &|| {
            None
        });
        tx.send(ok).unwrap();
    });
    waiting(&d, 1);
    assert!(grant.units().is_empty(), "it holds nothing while it waits");
    assert_eq!(
        d.broker.used("gha"),
        7 + own,
        "only the other task's units are held"
    );
    drop(other);
    assert!(rx.recv_timeout(Duration::from_secs(60)).unwrap());
    h.join().unwrap();
    assert_eq!(grant.units().get("gha"), Some(&4));
}

#[test]
fn landing_width_counts_only_units_held_below_landing() {
    // The waiting request keeps free units set aside for `pool_reserve_max_s`, ten minutes by
    // default, and the batch's own two below wait until it lapses. A second is enough: nothing
    // here reads the reservation.
    let (_s, d, _own) = world_with_resources("[order]\npool_reserve_max_s = 1\n");
    // Six units are held by a check and a request waits for more: the width still sees the
    // two free, where it used to see none because someone waited.
    let _check = take(&d, 900, "#900 check", 6, false);
    // A request for all eight cannot be met, so it waits.
    let dd = d.clone();
    std::thread::spawn(move || {
        let _held = take(&dd, 1, "#1 test step", 8, false);
    });
    waiting(&d, 1);
    assert_eq!(
        mason_daemon::shard_width::width_now(&d, "ubuntu-latest", 4),
        2
    );
    // A landing batch's own units are not busy for the next wave.
    // It asks with a landing rank, so the waiting request's reservation does not hold it back.
    let rank = Rank::new(false, 3, 2, 901, 901, false).landing();
    let _own = take_ranked(&d, 901, rank, "batch b1 lint", 2, false);
    assert_eq!(
        mason_daemon::shard_width::width_now(&d, "ubuntu-latest", 4),
        2
    );
}
