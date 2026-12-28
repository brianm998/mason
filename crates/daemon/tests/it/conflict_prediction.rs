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

#[test]
fn a_stale_task_does_not_keep_clean_tasks_out_of_one_batch() {
    // The batch is full at four, so it forms as soon as all four wait, without the window. A
    // stale task counted as conflicting with the others would lead the first batch alone.
    let w = world(
        "window = \"600s\"\nmax_size = 4\nresolver = \"sh resolve.sh\"\n[plan]\ndifficult_max = 4\n",
        &[("resolve.sh", "exit 1\n")],
    );
    let stale = w.task("stale edits shared", &[("shared.txt", "from the task\n")]);
    w.s.push_files(&[("shared.txt", "from develop\n")], "develop moves");
    let clean: Vec<String> = (1..=3)
        .map(|i| {
            let file = format!("c/{i}.txt");
            w.task(&format!("clean {i}"), &[(&file, "c\n")])
                .0
                .to_string()
        })
        .collect();
    wait_for("the first batch to form", 300, || {
        !w.d.store.batches(Some("scratch"), 20).unwrap().is_empty()
    });
    let mut rows = w.d.store.batches(Some("scratch"), 20).unwrap();
    rows.sort_by_key(|r| r.id);
    let first: Vec<String> = rows[0].tasks.split(',').map(String::from).collect();
    assert!(clean.iter().all(|c| first.contains(c)), "{first:?}");
    // The base is what the stale task is held against, not another task.
    let pid = w.d.project_id_by_name("scratch").unwrap();
    mason_daemon::landing::with_predict(&w.d, pid, |p| {
        assert!(p
            .pairs()
            .iter()
            .all(|(a, b, _)| *a != stale.0 && *b != stale.0));
    });
}
