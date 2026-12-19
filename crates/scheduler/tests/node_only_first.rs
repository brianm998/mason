// SPDX-License-Identifier: GPL-3.0-or-later

//! A freed node slot goes first to work with no other host (#3268).
//! The node is a pool of one slot here; the rule is the one every queue uses.

use mason_scheduler::{Kind, Ledger, Needs, Rank};

fn rank(steps: u32, priority: u8, started: u64, id: u64) -> Rank {
    Rank::new(false, steps, priority, started, id, false)
}

fn gha(units: u32) -> Needs {
    Needs::of(&[("gha", units)])
}

/// A pool of one unit that is taken, with four waiters that arrived in the order given.
fn granted_in_order(ranks: Vec<(&str, Rank)>) -> Vec<String> {
    let mut l = Ledger::new();
    l.set_capacity("gha", 1, Kind::Pool);
    let holder = l.adopt(gha(1), "other", 0);
    let ids: Vec<(u64, String)> = ranks
        .into_iter()
        .enumerate()
        .map(|(i, (name, r))| (l.submit(r, gha(1), name, 10 + i as u64), name.to_string()))
        .collect();
    let mut out = vec![];
    let mut held = holder;
    for step in 0..ids.len() as u64 {
        l.release(held);
        let p = l.schedule(1000 + step, None, None);
        assert_eq!(p.grants.len(), 1, "one unit frees, one is granted: {p:?}");
        held = p.grants[0];
        out.push(ids.iter().find(|(i, _)| *i == held).unwrap().1.clone());
    }
    out
}

#[test]
fn a_waiter_with_no_other_host_takes_a_freed_node_slot_first() {
    // The node-only waiter is the youngest and of the same priority; it still goes first.
    let got = granted_in_order(vec![
        ("github-capable old", rank(2, 2, 10, 1)),
        ("github-capable newer", rank(2, 2, 20, 2)),
        ("node-only young", rank(2, 2, 90, 3).node_only()),
        ("node-only younger", rank(2, 2, 95, 4).node_only()),
    ]);
    assert_eq!(
        got,
        [
            "node-only young",
            "node-only younger",
            "github-capable old",
            "github-capable newer"
        ]
    );
    assert!(rank(2, 2, 90, 3).node_only().is_node_only());
    assert!(!rank(2, 2, 90, 3).is_node_only());
}

#[test]
fn waiters_that_can_use_github_keep_their_order() {
    let got = granted_in_order(vec![
        ("normal young", rank(2, 2, 50, 3)),
        ("high", rank(2, 1, 99, 4)),
        ("normal old", rank(2, 2, 10, 2)),
    ]);
    assert_eq!(got, ["high", "normal old", "normal young"]);
}
