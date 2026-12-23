// SPDX-License-Identifier: GPL-3.0-or-later
//! #2616: what a reopened batch finds in the store: the CI run it waited on for a commit and the
//! members it held back, both pruned once the batch is finished.

use mason_store::{HeldBackRow, Store};

#[test]
fn the_ci_record_and_the_held_back_members_round_trip_and_are_pruned() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    let a = s.add_batch("p", "1,2", 1).unwrap();
    let b = s.add_batch("p", "3", 2).unwrap();
    assert!(s.batch_ci(a, "abc").unwrap().is_none());
    s.put_batch_ci(a, "abc", "mason/ci/p-b1-1", 7, "", 5)
        .unwrap();
    assert_eq!(s.batch_ci(a, "abc").unwrap().unwrap().run, "");
    s.put_batch_ci(a, "abc", "mason/ci/p-b1-1", 7, "42", 6)
        .unwrap();
    let r = s.batch_ci(a, "abc").unwrap().unwrap();
    assert_eq!(
        (r.ref_name.as_str(), r.floor, r.run.as_str()),
        ("mason/ci/p-b1-1", 7, "42")
    );
    // The rerun count stays when the run is named again, and is set only on a record (#3800).
    s.put_batch_ci_reruns(a, "abc", 2, "42:3").unwrap();
    s.put_batch_ci(a, "abc", "mason/ci/p-b1-1", 7, "42", 7)
        .unwrap();
    let r = s.batch_ci(a, "abc").unwrap().unwrap();
    assert_eq!((r.reruns, r.asked.as_str()), (2, "42:3"));
    // Another commit has no record.
    assert!(s.batch_ci(a, "def").unwrap().is_none());
    let rows = vec![
        HeldBackRow {
            task: 9,
            kind: "deferred".into(),
            files: "A.md".into(),
            mates: "#8".into(),
        },
        HeldBackRow {
            task: 4,
            kind: "ejected".into(),
            files: "B.md".into(),
            mates: String::new(),
        },
    ];
    s.put_batch_held_back(a, &rows).unwrap();
    let got = s.batch_held_back(a).unwrap();
    assert_eq!(got.iter().map(|r| r.task).collect::<Vec<_>>(), vec![4, 9]);
    // A later write replaces the earlier rows.
    s.put_batch_held_back(a, &rows[..1]).unwrap();
    assert_eq!(s.batch_held_back(a).unwrap().len(), 1);
    // Finished batches are pruned; unfinished ones keep their rows.
    s.put_batch_ci(b, "x", "r", 0, "1", 5).unwrap();
    s.put_batch_held_back(b, &rows[..1]).unwrap();
    s.abandon_batch(a, "gone", 10).unwrap();
    s.prune_batch_resume().unwrap();
    assert!(s.batch_ci(a, "abc").unwrap().is_none());
    assert!(s.batch_held_back(a).unwrap().is_empty());
    assert!(s.batch_ci(b, "x").unwrap().is_some());
    assert_eq!(s.batch_held_back(b).unwrap().len(), 1);
}
