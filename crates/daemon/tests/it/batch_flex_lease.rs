// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch's whole sharded suite on GitHub asks for 1 to N runner units, as a task check
//! does, and takes what is free: it does not wait for all N to be free at once while smaller
//! checks pass it. Nothing here asserts a duration; each step waits for the state it names.

use crate::gha_hop::{hold, world, ON};
use crate::support::wait_for;
use mason_core::TaskId;
use mason_daemon::suites::{BatchCover, Members};
use mason_scheduler::Rank;
use std::sync::Arc;
use std::time::Duration;

fn cover() -> BatchCover {
    BatchCover {
        owner: Some(Arc::new(mason_daemon::remote::BatchOwner {
            task: TaskId(1535),
            // A landing batch's own requests are ranked as a landing's (landing.rs), so the unit kept
            // for landing (a248e3244e) is free to it.
            rank: Rank::new(false, 3, 2, 1535, 1535, false).landing(),
            tasks: vec![TaskId(1535)],
            runs: vec![],
            watch: false,
            project: String::new(),
            kept: Default::default(),
        })),
        held: None,
        pool: None,
        ..Default::default()
    }
}

fn sharded(name: &str, narrowed: bool) -> Arc<mason_testing::Suite> {
    let mut s = (*crate::gha_hop::suite(None)).clone();
    s.name = name.to_string();
    s.shards = 8;
    s.shard_command = Some("cargo test --shard {shard}".into());
    s.narrowed = narrowed;
    if narrowed {
        s.dev_shard_command = Some("cargo test --shard {shard}".into());
    }
    Arc::new(s)
}

type Asked = std::sync::mpsc::Receiver<(mason_daemon::sched::Lease, u32)>;

fn ask(d: &Arc<mason_daemon::Daemon>, suite: Arc<mason_testing::Suite>) -> Asked {
    let (tx, rx) = std::sync::mpsc::channel();
    let d = d.clone();
    std::thread::spawn(move || {
        let (lease, _pool) = cover()
            .runner_lease(
                &d,
                "scratch",
                &mason_definition::Definition::empty(),
                &suite,
                &Members::default(),
                "batch b1535-test",
                false,
            )
            .expect("placed on GitHub")
            .expect("the wait was not ended");
        let n = lease.units().get("gha").copied().unwrap_or(0);
        let _ = tx.send((lease, n));
    });
    rx
}

#[test]
fn a_whole_batch_suite_is_granted_the_free_units_and_splits_that_many_ways() {
    let (_s, d) = world(ON);
    d.broker.set_limit("gha", 8).unwrap();
    // Five of the eight units are held by task checks. The suite cannot finish on fewer than
    // four runners, so three free units are not taken: the request waits for a fourth.
    let mut held: Vec<_> = (0..5).map(|i| hold(&d, "gha", 901 + i)).collect();
    let rx = ask(&d, sharded("bf-whole", false));
    wait_for("the request queued for runner units", 60, || {
        d.broker.gha_waiting() == 1
    });
    assert_eq!(d.broker.used("gha"), 5, "it holds nothing while it waits");
    held.pop();
    let (lease, n) = rx
        .recv_timeout(Duration::from_secs(300))
        .expect("granted what is free, not all 8");
    assert_eq!(n, 4);
    assert_eq!(lease.granted_runners(), Some(4));
    assert_eq!(
        mason_daemon::remote::shards_granted(8, lease.granted_runners()),
        4,
        "the run splits into as many shards as it holds units"
    );
    assert_eq!(d.broker.used("gha"), 8);
}

#[test]
fn a_bounded_split_keeps_its_own_cap_and_all_its_shards() {
    let (_s, d) = world(ON);
    d.broker.set_limit("gha", 8).unwrap();
    let rx = ask(&d, sharded("bf-narrow", true));
    let (lease, _n) = rx.recv_timeout(Duration::from_secs(300)).expect("granted");
    assert_eq!(lease.granted_runners(), None, "not a flexible lease");
}
