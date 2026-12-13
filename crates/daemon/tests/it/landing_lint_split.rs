// SPDX-License-Identifier: GPL-3.0-or-later

//! #2039: a batch red only on the lint tier is split with lint alone; one red on a test suite
//! still splits with the full suites.

use crate::support;
use support::lw::*;
use support::*;

/// A batch that forms when it holds exactly `size` tasks, with a lint tier and one test suite.
fn tiers(size: usize) -> String {
    format!(
        "window = \"60s\"\nmax_size = {size}\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
    )
}

/// A `checks.sh` that appends each suite's name to `log`. `lint` is red while `x/red.lint` is
/// in the tree and `alpha` while `x/red.alpha` is; neither names a file, so no task is blamed
/// by file and the batch is split.
fn script(log: &std::path::Path) -> String {
    format!(
        "#!/bin/sh\nn=\"$1\"\necho \"$n\" >> {}\necho \"1..1\"\nif [ -f \"x/red.$n\" ]; then\n  echo \"not ok 1 - $n\"; exit 1\nfi\necho \"ok 1 - $n\"\n",
        log.display()
    )
}

fn calls(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

#[test]
fn a_lint_only_red_is_split_with_lint_alone_and_the_rest_land_after_their_own_suites() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let checks = script(&log);
    let w = world(&tiers(4), &[("checks.sh", &checks)]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("bad", &[("x/red.lint", "boom")]);
    let t3 = w.task("three", &[("x/three.txt", "3")]);
    let t4 = w.task("four", &[("x/four.txt", "4")]);
    wait_for("the innocent tasks to land", 240, || {
        w.landed(t1) && w.landed(t3) && w.landed(t4)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t2).is_some());
    assert!(w.on_main("x/one.txt") && !w.on_main("x/red.lint"));
    let c = calls(&log);
    let lint = c.iter().filter(|n| *n == "lint").count();
    let alpha = c.iter().filter(|n| *n == "alpha").count();
    // The whole batch, the split's subsets, and the survivors' own verification each ran lint.
    assert!(lint >= 3, "{c:?}");
    // The split ran lint alone (#2039): the test suite ran only in the finish of each sub-batch
    // that was green on lint ({one, bad} splits again, so {three, four} and {one} finish: two),
    // as the red round never got as far as the suites.
    assert_eq!(alpha, 2, "the split ran the test suite: {c:?}");
    // A green sub-batch lands early with its own finish.
    assert!(notes(&w).iter().any(|n| n.contains("landed early")));
}

#[test]
fn a_test_suite_red_still_splits_with_the_full_suites() {
    let probe = tempfile::tempdir().unwrap();
    let log = probe.path().join("calls");
    let checks = script(&log);
    let w = world(&tiers(3), &[("checks.sh", &checks)]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("bad", &[("x/red.alpha", "boom")]);
    let t3 = w.task("three", &[("x/three.txt", "3")]);
    wait_for("the innocent tasks to land", 240, || {
        w.landed(t1) && w.landed(t3)
    });
    wait_for("the culprit to go back", 60, || w.sent_back(t2).is_some());
    let c = calls(&log);
    // The whole batch, the split's subsets and the survivors each ran the suite.
    assert!(c.iter().filter(|n| *n == "alpha").count() >= 3, "{c:?}");
}
