// SPDX-License-Identifier: GPL-3.0-or-later

//! A check whose home is GitHub returns to a node once it has waited past `home_wait` without a
//! runner and a node has room. The clock is given to `place_of_at`; nothing here times a wait.
//! Not run: a real GitHub run or node job (`gha_hop` covers the queue move itself).

use crate::gha_hop::{ask, hold, node_full, queued, status, suite, world, NID, ON};
use mason_daemon::place::{place_of_at, Place};
use mason_daemon::step_home;

const T: u64 = 7;
const WAIT_MS: u64 = 300_000;

#[test]
fn a_check_waiting_on_a_full_github_account_runs_on_the_node_once_it_frees() {
    let (_s, d) = world(ON);
    let _other = hold(&d, "gha", 901);
    let busy = node_full(&d);
    let s = suite(None);
    let _rx = ask(&d, T, s.clone(), &[("gha", 1)]);
    queued(&d, 1);
    let at = |now| place_of_at(&d, "scratch", Some(T), &s, "check", now);
    // The node is full at the first check: the home is GitHub, and the request has no runner.
    assert!(matches!(at(0), Place::GitHub { .. }));
    // The node frees up, but the wait is not over: the check stays on GitHub.
    drop(busy);
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(NID), 2);
    assert!(matches!(at(1_000), Place::GitHub { .. }));
    // Past the wait, with the request still unserved: the home moves to the node.
    let p = at(1_001 + WAIT_MS);
    assert!(
        matches!(&p, Place::Node { name, .. } if name == "marmot"),
        "{p:?}"
    );
    let data = d.cfg.data_dir.to_string_lossy().to_string();
    let sw = step_home::switches(&data, "scratch", T);
    assert_eq!(sw.len(), 1, "{sw:?}");
    assert!(sw[0].contains("GitHub had no runner for"), "{sw:?}");
}
