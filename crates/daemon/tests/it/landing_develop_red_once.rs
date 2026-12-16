// SPDX-License-Identifier: GPL-3.0-or-later

//! A red that a landing base check confirms is recorded on develop once (s2994): one fix task,
//! a known-red entry the next batch is excused by, a freeze a green batch of other work does not
//! lift, sightings for the red-develop watch, and a lift when the tests pass at a moved tip.
//! No timing assertions.

use crate::support::*;
use mason_daemon::base_red_once::{lifted, record_confirmed, Confirmed};
use mason_daemon::{knownred, redwatch};
use std::collections::BTreeMap;

const TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn failing() -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([("cargo".to_string(), vec!["a::t::broken".to_string()])])
}

fn confirm(d: &std::sync::Arc<mason_daemon::Daemon>, members: &[u64], tip: &str) {
    let pid = d.project_id_by_name("scratch").unwrap();
    let f = failing();
    assert!(record_confirmed(
        d,
        pid,
        &Confirmed {
            failing: &f,
            members,
            tip,
            reason: "after batch #1 found the base red",
            body: "a::t::broken fails on the base",
            covering: None,
        },
    ));
}

fn fixes(d: &std::sync::Arc<mason_daemon::Daemon>) -> usize {
    d.world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.contains("is red on") && t.title.contains("a::t::broken"))
        .count()
}

#[test]
fn a_base_confirmed_red_files_one_fix_task_and_the_next_batch_excuses_it() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    confirm(&d, &[1], TIP);
    assert_eq!(fixes(&d), 1);
    let f = d.store.freezes().unwrap();
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].source, "base-red");
    assert!(f[0].fix_task.is_some());
    // A green batch of other work clears the post-land freeze only.
    d.store.clear_freeze("scratch").unwrap();
    assert_eq!(d.store.freezes().unwrap().len(), 1);
    // The next batch's failing test is excused.
    let known = knownred::known_for(&d.store, "cargo");
    let (new, excused) = knownred::split(&["a::t::broken".to_string()], &known);
    assert!(new.is_empty());
    assert_eq!(excused.len(), 1);
}

#[test]
fn the_same_base_red_in_two_batches_files_one_task() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    confirm(&d, &[1], TIP);
    confirm(&d, &[2], &"b".repeat(40));
    assert_eq!(fixes(&d), 1);
    assert_eq!(d.store.freezes().unwrap().len(), 1);
}

#[test]
fn a_landing_red_counts_as_a_sighting_for_the_red_develop_watch() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    confirm(&d, &[1, 2, 3], TIP);
    let now = mason_daemon::daemon::now_ms();
    let sights = d.store.red_sightings_since(0).unwrap();
    let r = redwatch::suspects(&sights, now, &|_, _| false);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].test, "a::t::broken");
    assert_eq!(r[0].tasks, vec![1, 2, 3]);
}

#[test]
fn the_base_red_freeze_lifts_when_the_tip_passes() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    confirm(&d, &[1], TIP);
    let suites = vec!["cargo".to_string()];
    // Still red at the recorded tip: nothing lifts.
    assert!(!lifted(&d.store, "scratch", TIP, &suites));
    // The tests pass at a moved tip.
    let moved = "c".repeat(40);
    d.store
        .put_partial_baseline(
            &moved,
            "cargo",
            &[],
            &["a::t::broken".to_string()],
            mason_daemon::daemon::now_ms() + 60_000,
        )
        .unwrap();
    assert!(lifted(&d.store, "scratch", &moved, &suites));
    assert!(d.store.freezes().unwrap().is_empty());
}
