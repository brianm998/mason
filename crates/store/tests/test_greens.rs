// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-test evidence of daemon-run snapshot runs (#2871): greens by key, reds that win over
//! greens, 14-day retention, and the compact tables (#3976).

use mason_store::migrations::{migrate_to, step_containing};
use mason_store::{Store, TEST_GREEN_KEEP_MS};
use rusqlite::Connection;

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

#[test]
fn greens_written_before_the_compact_table_are_still_credited() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("mason.db");
    {
        let mut c = Connection::open(&path).unwrap();
        migrate_to(&mut c, step_containing("test_greens_old").unwrap()).unwrap();
        c.execute_batch(
            "INSERT INTO test_greens(project, def_hash, tree, host_kind, test, task, at_ms) VALUES
                 ('p','h','t1','github','a',7,1000),
                 ('p','h','t1','github','b',7,3000),
                 ('p','h','t2','github','a',8,2000),
                 ('p','h','t3','node','c',9,4000),
                 ('q','h','t1','github','d',1,5000);
             INSERT INTO test_reds(project, def_hash, tree, test, at_ms) VALUES
                 ('p','h','t1','b',3000);",
        )
        .unwrap();
    }
    let s = Store::open(&path).unwrap();
    let all = |p: &str, t: &str, k: &str| {
        let got = s.credited_all(p, "h", t, k).unwrap();
        got.into_iter().collect::<Vec<_>>()
    };
    assert_eq!(all("p", "t1", "github"), names(&["a"]));
    assert_eq!(all("p", "t2", "github"), names(&["a"]));
    assert_eq!(all("p", "t3", "node"), names(&["c"]));
    assert_eq!(all("q", "t1", "github"), names(&["d"]));
    assert!(all("p", "t3", "github").is_empty());
    // Newest green first: t1's is 3000, t2's 2000.
    assert_eq!(
        s.green_trees("p", "h", "github", 5).unwrap(),
        names(&["t1", "t2"])
    );
    let mut rows = s
        .green_rows_of("p", &names(&["a", "b", "d"]), &names(&["t1", "t2", "t3"]))
        .unwrap();
    rows.sort();
    let a = |t: &str| (t.to_string(), "a".to_string());
    assert_eq!(rows, vec![a("t1"), a("t2")]);
    // A later run adds to the copied rows.
    s.put_test_greens("p", "h", "t2", "github", &names(&["a", "e"]), 10, 6000)
        .unwrap();
    assert_eq!(s.credited_all("p", "h", "t2", "github").unwrap().len(), 2);
    assert_eq!(
        s.green_trees("p", "h", "github", 1).unwrap(),
        names(&["t2"])
    );
}

#[test]
fn an_id_no_green_refers_to_is_pruned() {
    let (d, s) = open();
    let count = |table: &str| -> i64 {
        Connection::open(d.path().join("mason.db"))
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    };
    s.put_test_greens(
        "p",
        "h",
        "old",
        "github",
        &names(&["gone", "kept"]),
        1,
        1_000,
    )
    .unwrap();
    // A second put of a green already there does not make it newer.
    s.put_test_greens("p", "h", "old", "github", &names(&["gone"]), 2, 2_000)
        .unwrap();
    s.put_test_greens("p", "h", "new", "github", &names(&["kept"]), 1, 5_000)
        .unwrap();
    assert_eq!(
        (count("test_green_keys"), count("test_green_names")),
        (2, 2)
    );
    // The first put is past the retention, the last is not. No names: only the pruning runs.
    s.put_test_greens(
        "p",
        "h",
        "none",
        "github",
        &[],
        1,
        1_500 + TEST_GREEN_KEEP_MS,
    )
    .unwrap();
    assert_eq!(
        (count("test_green_keys"), count("test_green_names")),
        (1, 1)
    );
    assert_eq!(count("test_greens"), 1);
    assert_eq!(s.credited_all("p", "h", "new", "github").unwrap().len(), 1);
}

/// A local develop pass (test groups) can be taken back by name, and the red full-run card, which
/// reads any host kind, does not see it.
#[test]
fn develop_passes_are_dropped_by_name_and_are_no_green_rows() {
    let (_d, st) = open();
    let ab = names(&["a", "b"]);
    st.put_test_greens("p", "h", "T", "develop", &ab, 1, 10)
        .unwrap();
    assert!(st
        .green_rows_of("p", &ab, &names(&["T"]))
        .unwrap()
        .is_empty());

    st.put_test_greens("p", "h", "T", "tree", &ab, 1, 10)
        .unwrap();
    st.drop_test_greens("p", "h", "T", "develop", &names(&["a", "unknown"]))
        .unwrap();
    let left = |kind: &str| -> Vec<String> {
        let set = st.credited_all("p", "h", "T", kind).unwrap();
        set.into_iter().collect()
    };
    assert_eq!(left("develop"), names(&["b"]));
    assert_eq!(left("tree"), ab, "another host kind keeps its rows");
    assert_eq!(st.green_rows_of("p", &ab, &names(&["T"])).unwrap().len(), 2);
}

#[test]
fn green_rows_are_only_of_the_trees_asked_for() {
    let (_d, s) = open();
    let green = |tree: &str, test: &str, at: u64| {
        s.put_test_greens("p", "h", tree, "github", &names(&[test]), 1, at)
            .unwrap();
    };
    green("t1", "a", 10);
    green("t1", "b", 10);
    green("t2", "a", 20);
    green("t3", "a", 30);
    // A red as new as the green, under another definition and with a run note.
    s.put_test_reds("p", "other", "t1", &names(&["b (over 900 s)"]), 10)
        .unwrap();
    let rows = |trees: &[&str]| {
        let mut r = s
            .green_rows_of("p", &names(&["a", "b"]), &names(trees))
            .unwrap();
        r.sort();
        r
    };
    let a = |t: &str| (t.to_string(), "a".to_string());
    assert_eq!(rows(&["t1", "t2"]), vec![a("t1"), a("t2")]);
    assert_eq!(rows(&["t3", "none"]), vec![a("t3")]);
    assert!(rows(&[]).is_empty());
    assert!(s
        .green_rows_of("p", &[], &names(&["t1"]))
        .unwrap()
        .is_empty());
    // Lists longer than one statement takes are split.
    let mut many: Vec<String> = (0..1_200).map(|i| format!("x{i}")).collect();
    many.extend(names(&["t2", "a"]));
    assert_eq!(s.green_rows_of("p", &many, &many).unwrap(), vec![a("t2")]);

    // The marker moves with a green added at the same or an earlier time, and with a red.
    let trees = names(&["t1", "t2"]);
    let marker = || s.green_marker("p", &trees).unwrap();
    let first = marker();
    green("t3", "b", 40);
    green("t1", "a", 50);
    assert_eq!(marker(), first, "nothing new on these trees");
    green("t2", "b", 20);
    let second = marker();
    assert_ne!(second, first);
    green("t2", "c", 5);
    let third = marker();
    assert_ne!(third, second);
    s.put_test_reds("p", "h", "t2", &names(&["a"]), 5).unwrap();
    let fourth = marker();
    assert_ne!(fourth, third);
    // A local develop pass is no green row, so it moves nothing.
    s.put_test_greens("p", "h", "t2", "develop", &names(&["b"]), 1, 60)
        .unwrap();
    assert_eq!(marker(), fourth);
}
