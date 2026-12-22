// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Placement by expected finish (#3143): queue wait plus run time per host. Data only; no
//! clocks are read.

use mason_daemon::place::NodeRoom;
use mason_daemon::placetimes as pt;

fn s(ms: u64, wait_ms: u64) -> pt::Sample {
    pt::Sample {
        ms,
        wait_ms,
        hit: false,
        at_ms: 0,
        picked: 0,
    }
}

fn room(free: u32) -> NodeRoom {
    NodeRoom {
        nid: "n1".into(),
        name: "marmot".into(),
        free,
        warm: true,
        die_c: None,
        ..Default::default()
    }
}

#[test]
fn a_run_goes_to_the_node_when_github_would_finish_later() {
    // The node runs the suite slower (10 min against 4) but GitHub's pool is full: 30 min wait.
    let gh = vec![s(4 * 60_000, 0); 3];
    let node = vec![s(10 * 60_000, 0); 3];
    let (kept, said) = pt::without_later_finish(
        vec![room(1)],
        "cargo",
        &gh,
        &|_| node.clone(),
        &|_| 0,
        30 * 60_000,
        true,
    );
    assert_eq!(kept.len(), 1);
    assert!(said.is_empty());
    // With the pool free GitHub finishes first and the node is left out, with a reason.
    let (kept, said) = pt::without_later_finish(
        vec![room(1)],
        "cargo",
        &gh,
        &|_| node.clone(),
        &|_| 0,
        0,
        true,
    );
    assert!(kept.is_empty());
    assert_eq!(said.len(), 1);
    // A busy node counts the request ahead of the run.
    let (kept, _) = pt::without_later_finish(
        vec![room(0)],
        "cargo",
        &gh,
        &|_| node.clone(),
        &|r| u64::from(r.free == 0),
        10 * 60_000,
        true,
    );
    assert!(kept.is_empty());
}

#[test]
fn a_waiting_run_moves_when_its_estimate_changes_by_the_margin() {
    let placed = 100 * 60_000;
    assert!(!pt::estimate_moved(placed, placed + placed / 10));
    assert!(!pt::estimate_moved(placed, placed - placed / 10));
    assert!(pt::estimate_moved(placed, placed + placed / 2));
    assert!(pt::estimate_moved(placed, placed / 2));
}
