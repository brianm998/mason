// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-test evidence of daemon-run snapshot runs (#2871): greens by key, reds that win over
//! greens, and 14-day retention.

use mason_store::{Store, TEST_GREEN_KEEP_MS};

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn open() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    (d, s)
}

#[test]
fn credited_returns_greens_and_not_the_red() {
    let (_d, s) = open();
    s.put_test_greens("p", "h", "t1", "github", &names(&["a", "b", "c"]), 7, 1_000)
        .unwrap();
    s.put_test_reds("p", "h", "t1", &names(&["b"]), 1_000)
        .unwrap();
    let got = s
        .credited("p", "h", "t1", "github", &names(&["a", "b", "c", "never"]))
        .unwrap();
    assert_eq!(got.into_iter().collect::<Vec<_>>(), names(&["a", "c"]));
    // A red recorded first still wins over a later green.
    s.put_test_reds("p", "h", "t2", &names(&["x"]), 1_000)
        .unwrap();
    s.put_test_greens("p", "h", "t2", "node", &names(&["x"]), 7, 2_000)
        .unwrap();
    assert!(s
        .credited("p", "h", "t2", "node", &names(&["x"]))
        .unwrap()
        .is_empty());
}

#[test]
fn another_host_kind_tree_or_definition_credits_nothing() {
    let (_d, s) = open();
    s.put_test_greens("p", "h", "t1", "github", &names(&["a"]), 1, 1_000)
        .unwrap();
    for (p, h, t, k) in [
        ("p", "h", "t1", "node"),
        ("p", "h", "t2", "github"),
        ("p", "h2", "t1", "github"),
        ("q", "h", "t1", "github"),
    ] {
        assert!(s.credited(p, h, t, k, &names(&["a"])).unwrap().is_empty());
    }
    assert_eq!(
        s.credited("p", "h", "t1", "github", &names(&["a"]))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_red_on_one_host_blocks_the_green_of_another() {
    let (_d, s) = open();
    s.put_test_greens("p", "h", "t", "github", &names(&["a"]), 1, 10)
        .unwrap();
    s.put_test_reds("p", "h", "t", &names(&["a"]), 11).unwrap();
    assert!(s
        .credited("p", "h", "t", "github", &names(&["a"]))
        .unwrap()
        .is_empty());
}

#[test]
fn rows_past_the_retention_are_pruned() {
    let (_d, s) = open();
    s.put_test_greens("p", "h", "old", "github", &names(&["a"]), 1, 1_000)
        .unwrap();
    s.put_test_reds("p", "h", "old", &names(&["r"]), 1_000)
        .unwrap();
    s.put_test_green_run("p", "h", "old", "github", 5, "r1", 1_000)
        .unwrap();
    let now = 1_000 + TEST_GREEN_KEEP_MS + 1;
    s.put_test_greens("p", "h", "new", "github", &names(&["b"]), 1, now)
        .unwrap();
    assert!(s
        .credited("p", "h", "old", "github", &names(&["a"]))
        .unwrap()
        .is_empty());
    assert!(s
        .test_green_run("p", "h", "old", "github")
        .unwrap()
        .is_none());
    // The old red is gone too: a fresh green of that test is credited again.
    s.put_test_greens("p", "h", "old", "github", &names(&["r"]), 1, now)
        .unwrap();
    assert_eq!(
        s.credited("p", "h", "old", "github", &names(&["r"]))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        s.credited("p", "h", "new", "github", &names(&["b"]))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_recorded_listing_is_read_back_per_key() {
    let (_d, s) = open();
    s.put_test_green_run("p", "h", "t", "github", 40, "run-1", 5)
        .unwrap();
    assert_eq!(
        s.test_green_run("p", "h", "t", "github").unwrap(),
        Some((40, "run-1".to_string()))
    );
    assert!(s.test_green_run("p", "h", "t", "node").unwrap().is_none());
}
