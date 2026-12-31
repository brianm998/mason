// SPDX-License-Identifier: GPL-3.0-or-later

//! #3747: the coverage map's refresh counts and reaches its pending tests. No llvm tools: a
//! refresh here is [`measure`] with a stand-in for running a test, stopped after a number of
//! tests rather than by a clock.

use mason_daemon::covmap::{
    counts_note, due, keep_prior, load_state, measure, shards_for_secs, store, work_secs,
    CoverageMap, Current, Ran, Refresh, MAX_SHARDS, OVER_LIMIT, STALL_ALERT_AFTER,
};
use mason_daemon::covtext::{fn_hashes, residue_hash};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const FILE: &str = "crates/c/src/a.rs";
const A_V1: &str = "pub fn run() -> u32 {\n    1\n}\npub fn other() -> u32 {\n    2\n}\n";
const A_V2: &str = "pub fn run() -> u32 {\n    9\n}\npub fn other() -> u32 {\n    2\n}\n";

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn v1(p: &str) -> Option<String> {
    (p == FILE).then(|| A_V1.to_string())
}

fn ran(function: &str) -> Ran {
    Ran {
        fns: set(&[&format!("{FILE}::{function}")]),
        files: set(&[FILE]),
        ..Default::default()
    }
}

/// A map of `A_V1` with these measured tests, each with the function it ran.
fn map_of(measured: &[(&str, &str)], commit: &str, made_at: u64) -> CoverageMap {
    let mut m = CoverageMap::new(commit, made_at);
    m.file_hashes.insert(FILE.into(), residue_hash(A_V1));
    for (n, h) in fn_hashes(A_V1) {
        m.fn_hashes.insert(format!("{FILE}::{n}"), h);
    }
    for (name, function) in measured {
        m.insert_test(
            "c/it",
            name,
            &set(&[&format!("{FILE}::{function}")]),
            &BTreeSet::new(),
        );
    }
    m
}

fn pend(m: &mut CoverageMap, key: &str, since: u64) {
    m.pending.insert(key.into());
    m.waiting.insert(key.into(), since);
}

/// One refresh at `made_at` with room for `budget` tests, one at a time. Gives the new map and
/// the tests that were tried, in order.
fn refresh(
    prior: &CoverageMap,
    listed: &BTreeSet<String>,
    made_at: u64,
    budget: usize,
    outcome: &(dyn Fn(&str) -> Result<Ran, String> + Sync),
) -> (CoverageMap, Vec<String>) {
    let asked = AtomicUsize::new(0);
    let tried = Mutex::new(Vec::new());
    let cur = Current::new(&v1);
    let map = measure(
        CoverageMap::new("tip", made_at),
        &Refresh {
            listed,
            prior: Some(prior),
            resume: false,
            changed: &BTreeSet::new(),
            cur: &cur,
            shard: (1, 1),
            workers: 1,
            go_on: &|| asked.fetch_add(1, Ordering::SeqCst) < budget,
            say: &|_| {},
        },
        &|_, key| {
            tried.lock().unwrap().push(key.to_string());
            outcome(key)
        },
    )
    .unwrap();
    (map, tried.into_inner().unwrap())
}

#[test]
fn pending_tests_count_toward_the_refresh_size() {
    let mut m = map_of(&[], "aaa", 100);
    for i in 0..1_710 {
        m.insert_test(
            "c/it",
            &format!("t::measured{i}"),
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
    }
    assert_eq!(shards_for_secs(Some(work_secs(&m, []))), 1);
    for i in 0..6_641 {
        pend(&mut m, &format!("c/it/t::pending{i}"), 100);
    }
    assert_eq!(shards_for_secs(Some(work_secs(&m, []))), MAX_SHARDS);

    // Measured seconds, where known, size the run; a stale test counts beside the pending ones.
    let mut m = map_of(&[("t::stale", "run")], "aaa", 100);
    for i in 0..200 {
        let key = format!("c/it/t::slow{i}");
        pend(&mut m, &key, 100);
        m.took.insert(key, 100);
    }
    assert_eq!(shards_for_secs(Some(work_secs(&m, []))), 2);
    m.took.insert("c/it/t::stale".into(), 700);
    assert_eq!(work_secs(&m, ["c/it/t::stale"]), 200 * 100 + 700);
    assert_eq!(shards_for_secs(Some(work_secs(&m, ["c/it/t::stale"]))), 3);
}

#[test]
fn a_refresh_measures_the_longest_waiting_tests_first() {
    let mut prior = map_of(&[], "aaa", 500);
    // Named so that the order by name is the opposite of the order by wait.
    pend(&mut prior, "c/it/t::a_newest", 400);
    pend(&mut prior, "c/it/t::b_middle", 300);
    pend(&mut prior, "c/it/t::z_oldest", 100);
    let listed = set(&[
        "c/it/t::0_added",
        "c/it/t::a_newest",
        "c/it/t::b_middle",
        "c/it/t::z_oldest",
    ]);
    let (map, tried) = refresh(&prior, &listed, 900, 2, &|_| Ok(ran("run")));
    assert_eq!(tried, ["c/it/t::z_oldest", "c/it/t::b_middle"]);
    // What was not reached keeps its place in line; a test new to the map starts waiting now.
    assert_eq!(map.pending, set(&["c/it/t::0_added", "c/it/t::a_newest"]));
    assert_eq!(map.waiting["c/it/t::a_newest"], 400);
    assert_eq!(map.waiting["c/it/t::0_added"], 900);
    assert_eq!(CoverageMap::decode(&map.encode()), Some(map));
}

#[test]
fn a_cut_off_refresh_keeps_entries_that_still_hold() {
    let mut prior = map_of(
        &[("t::holds", "other"), ("t::went_stale", "run")],
        "aaa",
        100,
    );
    prior.reads_measured = true;
    prior.insert_test(
        "c/it",
        "t::spawns",
        &set(&[&format!("{FILE}::other")]),
        &set(&["exec:c/tool"]),
    );
    prior.took.insert("c/it/t::went_stale".into(), 30);
    pend(&mut prior, "c/it/t::waiting", 50);

    // A runner that stops early: what holds is carried and what it measured is added.
    let listed = set(&["c/it/t::holds", "c/it/t::new_one", "c/it/t::waiting"]);
    let (map, _) = refresh(&prior, &listed, 900, 1, &|_| Ok(ran("run")));
    assert!(map.has_test("c/it/t::holds") && map.has_test("c/it/t::waiting"));
    assert_eq!(map.pending, set(&["c/it/t::new_one"]));

    // A shard that left no file at all, with the carried entries in it.
    let v2 = |p: &str| (p == FILE).then(|| A_V2.to_string());
    let mut new = CoverageMap::new("tip", 900);
    new.insert_test("c/it", "t::other_shard", &BTreeSet::new(), &BTreeSet::new());
    keep_prior(&mut new, &prior, &set(&[FILE]), &v2);
    assert!(new.has_test("c/it/t::holds"));
    assert!(new.has_test("c/it/t::other_shard"));
    // It ran changed code, or started a binary that may have changed: left to measure.
    assert_eq!(
        new.pending,
        set(&["c/it/t::spawns", "c/it/t::waiting", "c/it/t::went_stale"])
    );
    assert_eq!(new.waiting["c/it/t::waiting"], 50);
    assert_eq!(new.waiting["c/it/t::went_stale"], 900);
    assert_eq!(new.took["c/it/t::went_stale"], 30);
}

#[test]
fn tests_that_cannot_be_measured_do_not_count_as_work_left() {
    let skipped = "mason-daemon/exit_runner_budget/budget::runs";
    let slow = "c/it/t::slow";
    let listed = set(&[skipped, slow, "c/it/t::quick"]);
    let outcome = |key: &str| {
        if key == "c/it/t::slow" {
            Err(format!("{OVER_LIMIT} of 900 s, killed"))
        } else {
            Ok(ran("run"))
        }
    };
    let (map, _) = refresh(&map_of(&[], "aaa", 100), &listed, 900, 9, &outcome);
    assert_eq!(map.pending, set(&[slow, skipped]), "selection runs both");
    assert_eq!(map.never, set(&[slow, skipped]));
    assert_eq!(map.work_left(), 0);
    assert_eq!(work_secs(&map, []), 0);
    assert_eq!(
        counts_note(&map),
        "1 tests measured, 0 pending (not reached), 2 not measurable"
    );
    assert!(!due(Some(&map), 900 + 7 * 3600, false, false, false));

    // The next refresh tries the slow one after everything else, and keeps its mark.
    let mut listed = listed;
    listed.insert("c/it/t::z_added".into());
    let (next, tried) = refresh(&map, &listed, 1_000, 9, &outcome);
    assert_eq!(tried, ["c/it/t::z_added", slow]);
    assert_eq!(next.never, set(&[slow, skipped]));
    assert_eq!(CoverageMap::decode(&next.encode()), Some(next));
}

#[test]
fn repeated_refreshes_empty_the_pending_list() {
    let listed: BTreeSet<String> = (0..10).map(|i| format!("c/it/t::t{i}")).collect();
    let mut map = map_of(&[], "aaa", 100);
    for k in &listed {
        pend(&mut map, k, 100);
    }
    let mut left = vec![map.work_left()];
    for round in 1..=4 {
        map = refresh(&map, &listed, 100 + round, 3, &|_| Ok(ran("run"))).0;
        left.push(map.work_left());
    }
    assert_eq!(left, [10, 7, 4, 1, 0]);
    assert_eq!(map.test_count(), 10, "no measurement was lost on the way");
}

#[test]
fn a_pending_count_that_does_not_fall_raises_an_alert() {
    let dir = tempfile::tempdir().unwrap();
    let with = |pending: usize| {
        let mut m = map_of(&[], "aaa", 100);
        for i in 0..pending {
            pend(&mut m, &format!("c/it/t::p{i}"), 100);
        }
        m
    };
    let alert = || load_state(dir.path()).stall_alert("mason");
    store(dir.path(), &with(5), "aaa");
    for _ in 1..STALL_ALERT_AFTER {
        store(dir.path(), &with(5), "aaa");
    }
    assert_eq!(alert(), None);
    store(dir.path(), &with(6), "aaa");
    let t = alert().expect("three refreshes without fewer pending tests");
    assert!(t.contains("6 pending") && t.contains("mason"), "{t}");
    store(dir.path(), &with(4), "aaa");
    assert_eq!(alert(), None);
}
