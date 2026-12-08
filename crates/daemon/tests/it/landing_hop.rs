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
