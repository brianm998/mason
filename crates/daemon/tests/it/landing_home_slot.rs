// SPDX-License-Identifier: GPL-3.0-or-later

//! #3169: a landing batch keeps its checks on the node slot that built it.
//!
//! A project in `remote` mode with seeded nodes (as `step_home_host`). The clock is given to
//! `batch_place_at`, so nothing waits and no assertion measures a duration. What is not run: a
//! check on a real node (the node hands the batch's slot key the slot it used last; `node_run`'s
//! unit tests cover that) or a restarted process (the home is read from its file every time, so
//! the file is what a restart sees).

use crate::gha_hop::{hold, status, world, NID, ON};
use mason_daemon::batch_home::{self, Home};
use mason_daemon::nodes;
use mason_daemon::place::{batch_place_at, Place};
use std::path::PathBuf;
use std::sync::Arc;

const B: u64 = 1825;
const WAIT_MS: u64 = 300_000;
const OTHER: &str = "n2";

fn free(d: &Arc<mason_daemon::Daemon>, nid: &str, name: &str) {
    d.nodes.seed(nid, name, status(0, false));
    d.broker.set_pool_units(&nodes::resource(nid), 2);
}

fn data(d: &Arc<mason_daemon::Daemon>) -> PathBuf {
    d.cfg.data_dir.clone()
}

fn node_of(p: &Place) -> (&str, &str) {
    match p {
        Place::Node { name, why, .. } => (name.as_str(), why.as_str()),
        other => panic!("not a node: {other:?}"),
    }
}

/// A batch whose first build ran on `zeta` (n2) slot 6, while `marmot` (n1) would win by name.
fn built_on_zeta(d: &Arc<mason_daemon::Daemon>) {
    free(d, NID, "marmot");
    free(d, OTHER, "zeta");
    batch_home::record_slot(&data(d), "scratch", B, OTHER, "zeta", 6, 1);
}

#[test]
fn a_fold_recheck_goes_to_the_slot_that_built_the_batch() {
    let (_s, d) = world(ON);
    built_on_zeta(&d);
    for (k, now) in [10_000u64, 20_000, 30_000].into_iter().enumerate() {
        let p = batch_place_at(&d, "scratch", B, now);
        let (name, why) = node_of(&p);
        assert_eq!(name, "zeta", "round {k}: {p:?}");
        assert!(
            why.contains("slot 6") && why.contains("on its home slot"),
            "{why}"
        );
    }
    // Another batch is not tied to it: it is placed as any landing check is.
    let other = batch_place_at(&d, "scratch", B + 1, 40_000);
    assert!(
        !matches!(&other, Place::Node { name, .. } if name == "zeta"),
        "{other:?}"
    );
}

#[test]
fn coordinator_only_still_places_a_batch_check_by_warmth() {
    let (_s, d) = world(&format!("{ON}coordinator_only = true\n"));
    assert!(mason_daemon::place::coordinator_only(&d));
    built_on_zeta(&d);
    let p = batch_place_at(&d, "scratch", B, 10_000);
    let (name, why) = node_of(&p);
    assert_eq!(name, "zeta", "{p:?}");
    assert!(why.contains("on its home slot"), "{why}");
}

#[test]
fn a_busy_home_slot_is_waited_for_then_left_with_a_note() {
    let (_s, d) = world(ON);
    built_on_zeta(&d);
    // The home node is full: two held units, two jobs.
    d.nodes.seed(OTHER, "zeta", status(2, false));
    let _a = hold(&d, &nodes::resource(OTHER), 901);
    let _b = hold(&d, &nodes::resource(OTHER), 902);
    let p = batch_place_at(&d, "scratch", B, 1_000);
    assert_eq!(node_of(&p).0, "zeta", "{p:?}");
    assert!(node_of(&p).1.contains("waiting"), "{p:?}");
    // Exactly at the wait it still waits.
    let p = batch_place_at(&d, "scratch", B, 1_000 + WAIT_MS);
    assert_eq!(node_of(&p).0, "zeta", "{p:?}");
    assert!(batch_home::left(&data(&d), "scratch", B).is_empty());
    // Past the wait it goes elsewhere and says why.
    let p = batch_place_at(&d, "scratch", B, 1_001 + WAIT_MS);
    let why = match &p {
        Place::GitHub { why, .. } | Place::Node { why, .. } => why.clone(),
        other => panic!("{other:?}"),
    };
    assert!(
        why.contains("batch left its home") && why.contains("was full"),
        "{why}"
    );
    assert!(node_of_opt(&p).is_none_or(|n| n != "zeta"), "{p:?}");
    let left = batch_home::left(&data(&d), "scratch", B);
    assert_eq!(left.len(), 1, "{left:?}");
}

fn node_of_opt(p: &Place) -> Option<&str> {
    match p {
        Place::Node { name, .. } => Some(name.as_str()),
        _ => None,
    }
}

#[test]
fn a_restart_keeps_the_batch_home() {
    let (_s, d) = world(ON);
    built_on_zeta(&d);
    let first = batch_home::get(&data(&d), "scratch", B).unwrap();
    assert_eq!(first, {
        let mut h = Home::new(OTHER, "zeta", 1, vec![]);
        h.slot = Some(6);
        h
    });
    // The home is only in its file: a process that starts afresh reads the same.
    assert!(data(&d).join("batch_homes.json").is_file());
    let text = std::fs::read_to_string(data(&d).join("batch_homes.json")).unwrap();
    assert!(
        text.contains("zeta") && text.contains("scratch:1825"),
        "{text}"
    );
    let p = batch_place_at(&d, "scratch", B, 5_000);
    assert_eq!(node_of(&p).0, "zeta", "{p:?}");
    batch_home::forget(&data(&d), "scratch", B);
    assert!(batch_home::get(&data(&d), "scratch", B).is_none());
}
