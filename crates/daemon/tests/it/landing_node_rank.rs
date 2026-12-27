// SPDX-License-Identifier: GPL-3.0-or-later

//! #2521: a landing batch's suite is offered a node's units ahead of test steps and checks.
//!
//! The (fake) GitHub pool is full and the (fake) node of two units is held by two agents' checks,
//! with a test step already waiting for it. The batch's suite waits for a runner unit, as
//! `BatchCover::runner_lease` makes the request. The next sweep re-opens it for the node's unit at
//! the batch's rank, so the first unit a check frees is the batch's, not the waiting test step's.
//! Nothing here asserts a duration: each step waits for the state it names. What is not run: the
//! suite's command on the node, only the lease the run holds.

use crate::gha_hop::{hold, queued, status, suite, world, NID, ON};
use crate::support::wait_for;
use mason_core::TaskId;
use mason_daemon::sched::Lease;
use mason_daemon::suites::{BatchCover, BatchPool, Members};
use mason_daemon::Daemon;
use mason_scheduler::{Needs, Rank};
use std::sync::Arc;
use std::time::Duration;

fn held(d: &Arc<Daemon>, resource: &str, task: u64, label: &str) -> Lease {
    d.broker
        .acquire(
            TaskId(task),
            label,
            Rank::new(false, 3, 2, task, task, false),
            Needs::of(&[(resource, 1)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap()
}

fn cover() -> BatchCover {
    BatchCover {
        owner: Some(Arc::new(mason_daemon::remote::BatchOwner {
            task: TaskId(1447),
            rank: Rank::new(false, 3, 2, 1447, 1447, false).landing(),
            tasks: vec![TaskId(1447)],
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

type Asked = std::sync::mpsc::Receiver<Option<(Lease, Arc<BatchPool>)>>;

fn batch_suite(d: &Arc<Daemon>, name: &str) -> Asked {
    let mut s = (*suite(None)).clone();
    s.name = name.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    let d = d.clone();
    std::thread::spawn(move || {
        let got = cover()
            .runner_lease(
                &d,
                "scratch",
                &mason_definition::Definition::empty(),
                &s,
                &Members::default(),
                "batch b1447-cargo-workspace",
                false,
            )
            .map(|r| r.expect("the wait was not ended"));
        let _ = tx.send(got);
    });
    rx
}

#[test]
fn the_freed_node_unit_goes_to_the_landing_suite_before_a_waiting_test_step() {
    let (_s, d) = world(ON);
    let res = mason_daemon::nodes::resource(NID);
    let _gh = hold(&d, "gha", 901);
    d.nodes.seed(NID, "marmot", status(2, false));
    d.broker.set_pool_units(&res, 2);
    let check_a = held(&d, &res, 2503, "#2503 check");
    let _check_b = held(&d, &res, 2397, "#2397 check");
    // A test step waits for the node already, ranked below the batch.
    let step = {
        let (tx, rx) = std::sync::mpsc::channel();
        let d = d.clone();
        let res = res.clone();
        std::thread::spawn(move || {
            let l = d
                .broker
                .acquire(
                    TaskId(7),
                    "#7",
                    Rank::new(false, 3, 2, 7, 7, false),
                    Needs::of(&[(res.as_str(), 1)]),
                    &|| true,
                    &mut |_| {},
                )
                .unwrap();
            let _ = tx.send(l);
        });
        rx
    };
    wait_for("the test step queued for the node", 60, || {
        d.broker.waiting_for(&res) == 1
    });
    let rx = batch_suite(&d, "ln-rank");
    queued(&d, 1);
    assert_eq!(
        mason_daemon::gha_hop::sweep(&d),
        1,
        "the full node is offered to the landing suite"
    );
    assert!(rx.try_recv().is_err(), "every node unit is still held");
    let seen = d.broker.snapshot();
    let node = seen["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == res.as_str())
        .unwrap()["node"]
        .clone();
    assert_eq!(node["holders"].as_array().unwrap().len(), 2);
    assert_eq!(node["holders"][0]["kind"], "check");
    assert_eq!(node["waiting"][0]["kind"], "landing", "{node}");
    assert_eq!(node["waiting"][1]["kind"], "test step", "{node}");
    drop(check_a);
    let (lease, pool) = rx
        .recv_timeout(Duration::from_secs(60))
        .unwrap()
        .expect("the batch asked");
    assert_eq!(lease.node().as_deref(), Some(NID));
    assert!(lease.units().is_empty(), "it holds no runner unit");
    assert!(!pool.out());
    assert!(
        step.try_recv().is_err(),
        "the test step did not take the unit the landing suite was ranked for"
    );
}

#[test]
fn a_landing_suite_no_node_covers_stays_in_the_github_line() {
    let (_s, d) = world(ON);
    let _gh = hold(&d, "gha", 901);
    // No node is paired: nothing covers the suite.
    let rx = batch_suite(&d, "ln-uncovered");
    queued(&d, 1);
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 0);
    assert!(rx.try_recv().is_err());
    assert_eq!(d.broker.hop_candidates().len(), 1);
}

#[test]
fn a_node_held_only_by_landing_work_is_not_offered_to_another_landing_suite() {
    let (_s, d) = world(ON);
    let res = mason_daemon::nodes::resource(NID);
    let _gh = hold(&d, "gha", 901);
    d.nodes.seed(NID, "marmot", status(1, false));
    d.broker.set_pool_units(&res, 1);
    let _batch = held(&d, &res, 1446, "batch b1446-cargo-workspace");
    let rx = batch_suite(&d, "ln-all-landing");
    queued(&d, 1);
    assert_eq!(
        mason_daemon::gha_hop::sweep(&d),
        0,
        "nothing lower-ranked holds a unit there to be freed for it"
    );
    assert!(rx.try_recv().is_err());
}
