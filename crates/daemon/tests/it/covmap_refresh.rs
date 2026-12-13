// SPDX-License-Identifier: GPL-3.0-or-later

//! #2647: after a landing changes a mapped function, the stale tests are the ones an incremental
//! map run lists, and once they are measured again the next pick no longer adds them as
//! "code changed since the map was made". A hand-made map; no llvm tools needed.

use mason_daemon::covmap::{
    age_note, should_refresh, stale_count, CoverageMap, FORMAT, REFRESH_FLOOR_SECS,
};
use mason_daemon::covtext::{fn_hashes, residue_hash};
use std::collections::BTreeSet;

const A_V1: &str = "pub fn run() -> u32 {\n    1\n}\npub fn other() -> u32 {\n    2\n}\n";
const A_V2: &str = "pub fn run() -> u32 {\n    9\n}\npub fn other() -> u32 {\n    2\n}\n";
const FILE: &str = "crates/c/src/a.rs";

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// A map of `text`: `t::uses_run` ran `run`, `t::uses_other` ran `other`.
fn map_of(text: &str, commit: &str, made_at: u64) -> CoverageMap {
    let mut m = CoverageMap {
        commit: commit.into(),
        made_at,
        version: FORMAT,
        ..Default::default()
    };
    m.bins
        .insert("c/it".into(), "crates/c/tests/it/main.rs".into());
    m.file_hashes.insert(FILE.into(), residue_hash(text));
    for (n, h) in fn_hashes(text) {
        m.fn_hashes.insert(format!("{FILE}::{n}"), h);
    }
    let none = BTreeSet::new();
    m.insert_test(
        "c/it",
        "t::uses_run",
        &set(&[&format!("{FILE}::run")]),
        &none,
    );
    m.insert_test(
        "c/it",
        "t::uses_other",
        &set(&[&format!("{FILE}::other")]),
        &none,
    );
    m
}

#[test]
fn a_landed_change_makes_exactly_its_tests_stale_until_they_are_measured_again() {
    let old = map_of(A_V1, "aaa", 100);
    let v1 = |p: &str| (p == FILE).then(|| A_V1.to_string());
    let v2 = |p: &str| (p == FILE).then(|| A_V2.to_string());
    assert_eq!(stale_count(&old, &v1), 0);
    // The landing changed `run`: only the test that ran it is stale.
    assert_eq!(stale_count(&old, &v2), 1);

    // The incremental run measures it again: the new map holds at the new tip.
    let new = map_of(A_V2, "bbb", 100 + REFRESH_FLOOR_SECS);
    assert_eq!(stale_count(&new, &v2), 0);

    // The landing asks for the run only above the threshold and past the age floor.
    let late = 100 + REFRESH_FLOOR_SECS;
    assert!(should_refresh(Some(&old), late, Some(1), 0));
    assert!(!should_refresh(Some(&old), late, Some(1), 300));
    assert_eq!(
        age_note(&old, 100 + 9 * 3600, 1328),
        "map 9 h old, 1,328 entries stale"
    );
}
