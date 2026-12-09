// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Placement by measured run time (#2029) against a real daemon's store: what finished runs
//! leave behind, the limit streak that keeps a suite off a node, and the comparison with
//! GitHub. Run times are data written to the store; nothing here asserts a duration. The whole
//! path with a paired node is the exit script `scripts/exit/s2055.sh`.

use crate::support::*;
use mason_daemon::placetimes as pt;

const MIN: u64 = 60_000;

#[test]
fn a_slow_node_history_against_a_fast_github_one_leaves_the_node_out_and_says_why() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    for _ in 0..10 {
        pt::record(
            &d,
            "scratch",
            "cargo-build",
            "n1",
            "marmot",
            28 * MIN,
            0,
            false,
        );
    }
    for _ in 0..3 {
        pt::record(
            &d,
            "scratch",
            "cargo-build",
            pt::GITHUB,
            pt::GITHUB,
            3 * MIN,
            0,
            false,
        );
    }
    let node = pt::samples(&d, "scratch", "cargo-build", "n1");
    let gh = pt::samples(&d, "scratch", "cargo-build", pt::GITHUB);
    assert_eq!(node.len(), 10);
    assert_eq!(gh.len(), 3);
    let slow = pt::too_slow(&node, &gh, 150).expect("the node is too slow");
    assert_eq!(
        pt::slow_text("cargo-build", "marmot", &slow),
        "cargo-build takes 28 min on marmot (median of 10) and 3 min on GitHub: waiting for GitHub"
    );
    // Another suite has no history on the node: it is tried.
    assert!(pt::samples(&d, "scratch", "clippy", "n1").is_empty());
}

#[test]
fn only_the_last_ten_runs_are_kept() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    for i in 0..14 {
        pt::record(&d, "scratch", "k", "n1", "marmot", (i + 1) * MIN, 0, false);
    }
    let v = pt::samples(&d, "scratch", "k", "n1");
    assert_eq!(v.len(), 10);
    assert_eq!(v[0].ms, 14 * MIN, "newest first");
}

#[test]
fn two_limit_hits_in_a_row_keep_the_suite_off_the_node_and_a_green_between_resets_the_count() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let off = |k: &str| {
        d.nodes
            .refused("n1", "scratch", k, mason_daemon::daemon::now_ms())
    };
    pt::record(&d, "scratch", "a", "n1", "marmot", 60 * MIN, 0, true);
    assert!(!off("a"), "one hit is not a streak");
    let before = mason_daemon::daemon::now_ms();
    pt::record(&d, "scratch", "a", "n1", "marmot", 60 * MIN, 0, true);
    let after = mason_daemon::daemon::now_ms();
    let now = after;
    assert!(off("a"), "two in a row");
    let why = d.nodes.limit_refusal("n1", "scratch", "a", now).unwrap();
    assert!(
        why.contains("reached its limit on marmot 2 times in a row"),
        "{why}"
    );
    assert!(
        d.nodes
            .refused("n1", "scratch", "a", before + pt::LIMIT_REFUSED_MS - 1),
        "held for the 30 minutes"
    );
    assert!(
        !d.nodes
            .refused("n1", "scratch", "a", after + pt::LIMIT_REFUSED_MS),
        "after 30 minutes one run may try again"
    );
    // A green run in between: no streak.
    pt::record(&d, "scratch", "b", "n1", "marmot", 60 * MIN, 0, true);
    pt::record(&d, "scratch", "b", "n1", "marmot", 5 * MIN, 0, false);
    pt::record(&d, "scratch", "b", "n1", "marmot", 60 * MIN, 0, true);
    assert!(!off("b"));
    // Another node and another project are not held back.
    assert!(!d.nodes.refused("n2", "scratch", "a", now));
    assert!(!d.nodes.refused("n1", "other", "a", now));
}
