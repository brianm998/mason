// SPDX-License-Identifier: GPL-3.0-or-later

//! #3326: a restart keeps the suite runs of the same tree, whatever moved the command (the
//! known-red list, the skip list), and still cancels the run of another tree. Decided by the
//! function the recovered test step calls on the runs on record; no clock is read.

use mason_daemon::suites::{restart_decision, RestartRun};

const SEL: &str = "the suite's own command and picked tests";

fn run<'a>(id: &'a str, tree: &'a str, cmd: &'a str, skips: &'a [&'a str]) -> RestartRun<'a> {
    RestartRun {
        id,
        tree,
        cmd,
        sel: SEL,
        skips,
    }
}

#[test]
fn a_finished_run_survives_a_restart_whose_known_red_list_changed() {
    // The run on record left out one known-red test; the ledger now holds two.
    let old = [run("t1-u-cargo", "TREE", "cargo test --skip a", &["a"])];
    let now = run("", "TREE", "cargo test --skip a --skip b", &["a", "b"]);
    let (attach, cancel, tree_changed, command_changed) = restart_decision(&old, &now);
    assert_eq!(attach.as_deref(), Some("t1-u-cargo"), "the run is kept");
    assert!(cancel.is_empty());
    assert!(!tree_changed, "no tree changed");
    assert!(command_changed);
    // A ledger that lost its entries: the old run left out nothing the new one runs either way.
    let now = run("", "TREE", "cargo test", &[]);
    let old = [run("t1-u-cargo", "TREE", "cargo test", &[])];
    assert_eq!(
        restart_decision(&old, &now).0.as_deref(),
        Some("t1-u-cargo")
    );
}

#[test]
fn a_newly_selected_test_runs_alone_after_a_restart() {
    // The run on record left out `a`; the new command runs it. The old run never ran `a`, so it
    // is never taken for a pass of `a`: it is not attached to (the follow-up run of just `a` is
    // not built yet, so the suite starts again for this tree).
    let old = [run("t1-u-cargo", "TREE", "cargo test --skip a", &["a"])];
    let now = run("", "TREE", "cargo test", &[]);
    let (attach, cancel, tree_changed, _) = restart_decision(&old, &now);
    assert_eq!(attach, None);
    assert_eq!(cancel, vec!["t1-u-cargo".to_string()]);
    assert!(
        !tree_changed,
        "the tree is the same, only the command changed"
    );
}

#[test]
fn a_run_for_another_tree_is_still_cancelled() {
    let old = [run("t1-u-cargo", "TREE-1", "cargo test", &[])];
    // Same command, another tree.
    let now = run("", "TREE-2", "cargo test", &[]);
    let (attach, cancel, tree_changed, _) = restart_decision(&old, &now);
    assert_eq!(
        attach, None,
        "a result for another tree is never carried over"
    );
    assert_eq!(cancel, vec!["t1-u-cargo".to_string()]);
    assert!(tree_changed);
    // Another tree and a command that would otherwise be covered: still cancelled.
    let now = run("", "TREE-2", "cargo test --skip a", &["a"]);
    assert_eq!(restart_decision(&old, &now).0, None);
}
