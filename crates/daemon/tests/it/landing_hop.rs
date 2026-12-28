// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch's build floor, queued for a GitHub macOS runner while MASON's cap is full,
//! moves to a node that has room at the next node poll. The batch's request is made the way
//! `landing::Runner::run_held` makes it: no task, a suite for its place, ranked as the batch.
//! Nothing here asserts a duration; each step waits for the state it names.

use crate::gha_hop::{hold, node_full, queued, status, suite, world, NID, ON};
use mason_core::TaskId;
use mason_daemon::sched::{HopTarget, Lease};
use mason_daemon::Daemon;
use mason_scheduler::{Needs, Rank};
use std::sync::Arc;
use std::time::Duration;

/// The floor's request for the runner units of a macOS job, on a thread.
fn floor(d: &Arc<Daemon>) -> std::sync::mpsc::Receiver<Lease> {
    let (tx, rx) = std::sync::mpsc::channel();
    let d = d.clone();
    std::thread::spawn(move || {
        let lease = d
            .broker
            .acquire_hopping(
                TaskId(1236),
                "batch #1236",
                Rank::new(false, 3, 2, 1236, 1236, false),
                Needs::of(&[("gha", 1), ("gha-macos", 1)]),
                &|| true,
                &mut |_| {},
                false,
                None,
                HopTarget {
                    project: "scratch".into(),
                    task: None,
                    suite: suite(Some("macos-latest")),
                },
            )
            .unwrap();
        let _ = tx.send(lease);
    });
    rx
}

#[test]
fn a_floor_waiting_for_a_macos_runner_moves_to_a_node_with_xcode_and_room() {
    let (_s, d) = world(ON);
    let _cap = hold(&d, "gha-macos", 902);
    let res = mason_daemon::nodes::resource(NID);
    let busy = node_full(&d);
    let rx = floor(&d);
    queued(&d, 1);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0, "the node is full");
    assert!(rx.try_recv().is_err());
    drop(busy);
    d.nodes.seed(NID, "marmot", status(0, true));
    d.broker.set_pool_units(&res, 2);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 1);
    let lease = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("granted the node's unit");
    assert_eq!(lease.node().as_deref(), Some(NID));
    assert!(lease.units().is_empty(), "it holds no runner unit");
    assert_eq!(d.broker.used("gha-macos"), 1, "only the cap's holder");
}

#[test]
fn a_floor_stays_in_the_github_line_when_nodes_prefer_github() {
    let (_s, d) = world("[nodes]\nenabled = true\nprefer = \"github\"\n");
    let _cap = hold(&d, "gha-macos", 902);
    d.nodes.seed(NID, "marmot", status(0, true));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    let rx = floor(&d);
    queued(&d, 1);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0);
    assert!(rx.try_recv().is_err());
    assert_eq!(d.broker.hop_candidates().len(), 1);
}

// ---- a landing suite's own request for runner units -----------------------------------------

use mason_daemon::suites::{BatchCover, BatchPool, Members};

/// A batch's cover as `landing::Runner::hold_suites` makes it: an owner ranked as the batch, and
/// nothing of this machine held.
fn cover() -> BatchCover {
    BatchCover {
        owner: Some(Arc::new(mason_daemon::remote::BatchOwner {
            task: TaskId(1236),
            rank: Rank::new(false, 3, 2, 1236, 1236, false),
            tasks: vec![TaskId(1236)],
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

/// A suite of its own name: where a run was moved is remembered by project, task and suite name
/// for the whole test process, so tests that move one must not share a name.
fn named(name: &str) -> Arc<mason_testing::Suite> {
    let mut s = (*suite(None)).clone();
    s.name = name.to_string();
    Arc::new(s)
}

type Asked = std::sync::mpsc::Receiver<Option<(Lease, Arc<BatchPool>)>>;

/// What `run_over` does for a suite about to run, on a thread.
fn suite_lease(d: &Arc<Daemon>, suite: Arc<mason_testing::Suite>) -> Asked {
    let (tx, rx) = std::sync::mpsc::channel();
    let d = d.clone();
    std::thread::spawn(move || {
        let got = cover()
            .runner_lease(
                &d,
                "scratch",
                &mason_definition::Definition::empty(),
                &suite,
                &Members::default(),
                "batch b1236-test",
                false,
            )
            .map(|r| r.expect("the wait was not ended"));
        let _ = tx.send(got);
    });
    rx
}

#[test]
fn a_landing_suite_waiting_for_a_runner_moves_to_a_node_and_holds_no_runner_unit() {
    let (_s, d) = world(ON);
    let _cap = hold(&d, "gha", 901);
    let busy = node_full(&d);
    let rx = suite_lease(&d, named("ls-moves"));
    queued(&d, 1);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0, "the node is full");
    assert!(rx.try_recv().is_err());
    drop(busy);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 1);
    let (lease, pool) = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("the suite is placed on GitHub, so it asked");
    assert_eq!(lease.node().as_deref(), Some(NID));
    assert!(lease.units().is_empty(), "it holds no runner unit");
    assert!(
        !pool.out(),
        "a run that goes to GitHub after all asks for its units: it never claims any"
    );
    assert_eq!(d.broker.used("gha"), 1, "only the cap's holder");
}

#[test]
fn a_landing_suite_granted_a_runner_holds_it_and_gives_it_back() {
    let (_s, d) = world(ON);
    let (lease, pool) = suite_lease(&d, named("ls-granted"))
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("asked");
    assert!(lease.node().is_none());
    assert!(!lease.units().is_empty());
    assert!(pool.out());
    assert_eq!(d.broker.used("gha"), 1);
    pool.release();
    assert_eq!(d.broker.used("gha"), 0, "given back for the next in line");
    assert!(!pool.out());
}

#[test]
fn each_landing_suite_asks_for_its_own_runner_and_one_can_move_alone() {
    let (_s, d) = world(ON);
    // The pool has the one unit: the first suite holds it, the second waits behind it.
    let (first, _) = suite_lease(&d, named("ls-two-a"))
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("asked");
    assert_eq!(d.broker.used("gha"), 1);
    let second = suite_lease(&d, named("ls-two-b"));
    queued(&d, 1);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 1);
    let (lease, pool) = second
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("asked");
    assert_eq!(lease.node().as_deref(), Some(NID));
    assert!(!pool.out());
    assert!(first.node().is_none(), "the first stayed on GitHub");
    assert_eq!(d.broker.used("gha"), 1, "still the first suite's unit only");
}

#[test]
fn a_landing_suite_stays_in_the_github_line_when_nodes_prefer_github() {
    let (_s, d) = world("[nodes]\nenabled = true\nprefer = \"github\"\n");
    let _cap = hold(&d, "gha", 901);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    let rx = suite_lease(&d, named("ls-prefer"));
    queued(&d, 1);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0);
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_batch_without_an_owner_asks_for_nothing() {
    let (_s, d) = world(ON);
    let got = BatchCover::default().runner_lease(
        &d,
        "scratch",
        &mason_definition::Definition::empty(),
        &named("ls-none"),
        &Members::default(),
        "batch b1236-test",
        false,
    );
    assert!(got.is_none());
}
