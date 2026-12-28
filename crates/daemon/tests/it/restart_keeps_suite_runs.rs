// SPDX-License-Identifier: GPL-3.0-or-later

//! #3326: a restart keeps the suite runs of the same tree, whatever moved the command (the
//! known-red list, the skip list), and still cancels the run of another tree. Decided by the
//! function the recovered test step calls on the runs on record; no clock is read.

use crate::support::lw;
use mason_daemon::suites::{self, restart_decision, RestartRun};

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

#[test]
fn a_local_run_after_a_collected_github_run_starts_with_an_empty_log() {
    let def = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[impact]
"src/**" = ["cargo"]

[suite.cargo]
command = "true"
rerun = "echo 'TAP version 13'; echo '1..1'; echo 'ok 1 - {tests}'"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let w = lw::world(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\n",
        &[(".mason/mason.toml", def), ("src/a.txt", "")],
    );
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let project = w.d.project(pid).unwrap().clone();
    let logs = tempfile::tempdir().unwrap();
    let tree = tempfile::tempdir().unwrap();
    // What a collected GitHub run under this id leaves: a long log, its record, no host.
    let id = "b90-r1x-n-cargo";
    let log = logs.path().join(format!("{id}.log"));
    std::fs::write(&log, "a line from the GitHub run\n".repeat(1000)).unwrap();
    std::fs::write(
        logs.path().join(format!("{id}.remote")),
        "sha=abc\ncollected=1\n",
    )
    .unwrap();
    let out = suites::run_alone(
        &w.d,
        &project,
        &w.d.current_def(pid),
        &[("cargo".to_string(), vec!["only".to_string()])].into(),
        tree.path(),
        logs.path(),
        "b90-r1x",
        None,
        false,
        false,
        &suites::BatchCover::default(),
    );
    assert!(out.green, "{:?}", out.notes);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("ok 1 - only") && !text.contains("GitHub"),
        "{text}"
    );
    // Left there, a later GitHub placement of this tree would read the local log as its own.
    assert!(!logs.path().join(format!("{id}.remote")).exists());
}
