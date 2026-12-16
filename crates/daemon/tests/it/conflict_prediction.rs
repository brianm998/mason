// SPDX-License-Identifier: GPL-3.0-or-later

//! Conflict prediction (#2822): while tasks wait, a trial merge finds that two of them change
//! the same lines, so the first batch holds one of them and the clean task, and no conflict
//! resolver runs in its assembly. Real git, the real coordinator; no timing is asserted (the
//! window only has to outlast a few milliseconds of `git merge-tree`).

use crate::support;
use support::lw::*;
use support::*;

#[test]
fn a_predicted_conflict_keeps_the_pair_out_of_one_batch_and_no_resolver_runs() {
    // A resolver that always fails: a batch that needed it would note the conflict.
    let w = world(
        "window = \"3s\"\nresolver = \"sh resolve.sh\"\n",
        &[("resolve.sh", "exit 1\n")],
    );
    let a = w.task("a edits shared", &[("shared.txt", "from a\n")]);
    let b = w.task("b edits shared", &[("shared.txt", "from b\n")]);
    let c = w.task("c is clean", &[("c/only.txt", "c\n")]);
    wait_for("the first batch to form", 300, || {
        !w.d.store.batches(Some("scratch"), 20).unwrap().is_empty()
    });
    let mut rows = w.d.store.batches(Some("scratch"), 20).unwrap();
    rows.sort_by_key(|r| r.id);
    let first: Vec<String> = rows[0].tasks.split(',').map(String::from).collect();
    let (a, b, c) = (a.0.to_string(), b.0.to_string(), c.0.to_string());
    assert!(first.contains(&c), "{first:?}");
    assert!(
        first.contains(&a) != first.contains(&b),
        "one of the conflicting pair, not both: {first:?}"
    );
    assert!(
        !rows[0].note.contains("conflicts in tasks"),
        "{}",
        rows[0].note
    );
}
