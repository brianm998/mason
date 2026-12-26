// SPDX-License-Identifier: GPL-3.0-or-later

//! #2523: a node's room counts what the node runs, units no job holds are released, and a step
//! whose suite runs on GitHub holds no node unit.
//!
//! The clock is injected: `release_stale_holds` takes the time, so no test waits. What is not run:
//! a real node (the status is seeded, as in `gha_hop`) and a real GitHub (the queued-run move is
//! tested against the fake GitHub in `remote.rs`'s unit tests).

use crate::gha_hop::{ask, hold, node_full, queued, status, world, NID, ON};
use mason_daemon::nodes;
use std::time::Duration;

const GRACE_MS: u64 = 180_000;

#[test]
fn holds_with_no_job_on_the_node_are_released_after_the_grace_and_a_waiting_request_moves() {
    let (_s, d) = world(ON);
    let _other = hold(&d, "gha", 901);
    let res = nodes::resource(NID);
    // The node runs nothing; the broker holds both of its units for steps with no job there.
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker.set_pool_units(&res, 2);
    let _a = hold(&d, &res, 910);
    let _b = hold(&d, &res, 911);
    let rx = ask(&d, 7, crate::gha_hop::suite(None), &[("gha", 1)]);
    queued(&d, 1);
    assert!(nodes::release_stale_holds(&d, 0).is_empty(), "grace begins");
    assert!(nodes::release_stale_holds(&d, GRACE_MS - 1).is_empty());
    assert_eq!(d.broker.used(&res), 2);
    let out = nodes::release_stale_holds(&d, GRACE_MS);
    assert_eq!(out.iter().map(|r| r.units).sum::<u32>(), 2, "{out:?}");
    assert!(out[0].why.contains("no job"), "{}", out[0].why);
    assert_eq!(d.broker.used(&res), 0);
    // The views say what was released.
    let views = nodes::count_views(&d);
    assert_eq!(views[0]["broker_used"], 0);
    assert_eq!(views[0]["released"].as_array().unwrap().len(), 2);
    // The waiting request now moves to the node.
    assert_eq!(mason_daemon::gha_hop::sweep(&d), 1);
    let lease = rx.recv_timeout(Duration::from_secs(60)).expect("granted");
    assert_eq!(lease.node().as_deref(), Some(NID));
}

#[test]
fn a_surplus_that_goes_away_starts_its_grace_again() {
    let (_s, d) = world(ON);
    let res = nodes::resource(NID);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker.set_pool_units(&res, 2);
    let a = hold(&d, &res, 910);
    assert!(nodes::release_stale_holds(&d, 0).is_empty());
    // The node reports the job: the surplus is gone.
    d.nodes.seed(NID, "marmot", status(1, false));
    assert!(nodes::release_stale_holds(&d, GRACE_MS).is_empty());
    d.nodes.seed(NID, "marmot", status(0, false));
    assert!(nodes::release_stale_holds(&d, GRACE_MS + 1).is_empty());
    assert_eq!(d.broker.used(&res), 1);
    drop(a);
}

#[test]
fn a_node_running_jobs_the_broker_does_not_count_has_no_room_for_them() {
    let (_s, d) = world(ON);
    let res = nodes::resource(NID);
    d.broker.set_pool_units(&res, 2);
    let s = crate::gha_hop::suite(None);
    // Two checks run on the node (max 2); the broker holds nothing for them.
    d.nodes.seed(NID, "marmot", status(2, false));
    assert_eq!(d.broker.used(&res), 0);
    assert!(nodes::best_room(&d, "scratch", Some(&s)).is_none());
    d.nodes.seed(NID, "marmot", status(1, false));
    assert_eq!(nodes::best_room(&d, "scratch", Some(&s)).unwrap().free, 1);
}

#[test]
fn a_step_whose_suite_runs_on_github_gives_back_its_node_unit() {
    let (_s, d) = world(ON);
    let busy = node_full(&d);
    let res = nodes::resource(NID);
    assert_eq!(d.broker.used(&res), 1);
    let back = busy.giver().give_back_node_units();
    assert_eq!(back.get(&res), Some(&1));
    assert_eq!(d.broker.used(&res), 0);
    assert!(busy.giver().give_back_node_units().is_empty(), "once");
}

#[test]
fn free_units_are_the_smaller_of_the_brokers_and_the_nodes() {
    assert_eq!(nodes::reconciled_free(6, 6, Some((2, 6))), 0);
    assert_eq!(nodes::reconciled_free(6, 0, Some((2, 6))), 4);
    assert_eq!(nodes::reconciled_free(1, 0, Some((2, 2))), 0);
    assert_eq!(nodes::reconciled_free(3, 1, None), 2);
    assert_eq!(nodes::surplus_units(6, 2), 4);
    assert_eq!(nodes::surplus_units(1, 2), 0);
}

#[test]
fn a_github_only_suite_has_no_node_room() {
    let (_s, d) = world(ON);
    d.broker.set_pool_units(&nodes::resource(NID), 2);
    d.nodes.seed(NID, "marmot", status(0, false));
    let mut s = (*crate::gha_hop::suite(None)).clone();
    // The same suite without the key has room, so the empty answer below is the key's.
    assert!(nodes::best_room(&d, "scratch", Some(&s)).is_some());
    s.github_only = true;
    assert!(nodes::best_room(&d, "scratch", Some(&s)).is_none());
    assert!(nodes::rooms_with_full(&d, "scratch", Some(&s)).is_empty());
}
