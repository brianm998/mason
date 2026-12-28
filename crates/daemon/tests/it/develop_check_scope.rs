// SPDX-License-Identifier: GPL-3.0-or-later

//! #3127: an agent's `run_check` runs the diff's impact pick, never the cargo suite whole, on one
//! runner, and its greens are credited to the test step on the same tree. No clocks: the decisions
//! are pure functions and the store is read through the function the daemon records with.

use mason_daemon::checkscope::{may_run_whole, node_wins, shards_for};
use mason_daemon::suites::{family_hash, record_check_evidence, GREEN_KIND};
use mason_definition::Definition;
use mason_store::Store;
use mason_testing::{ParserKind, Suite};
use std::path::Path;

fn suite(name: &str, command: &str) -> Suite {
    let mut s = Suite::new(name, command, ParserKind::Regex);
    s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
    s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
    s
}

#[test]
fn a_run_check_never_runs_cargo_workspace_whole() {
    // In a develop check neither the impact map nor `full: true` lets the cargo suite run whole.
    assert!(!may_run_whole("cargo-workspace", true));
    // The test step and the landing batch are not asked: they run it whole.
    assert!(may_run_whole("cargo-workspace", false));
    // Other suites keep their own selection.
    assert!(may_run_whole("exit-scripts", true));
}

#[test]
fn a_run_check_takes_at_most_one_runner() {
    assert_eq!(shards_for(6, true), 0);
    assert_eq!(shards_for(1, true), 0);
    assert_eq!(shards_for(6, false), 6);
    // A node wins when its finish is within the margin of GitHub's, and only then.
    assert!(node_wins(Some(125), Some(100), 25));
    assert!(!node_wins(Some(126), Some(100), 25));
    assert!(!node_wins(None, Some(100), 25));
}

#[test]
fn a_run_check_green_is_credited_by_the_test_step_on_the_same_tree() {
    let mut def = Definition::empty();
    def.testing.suites = vec![
        suite("cargo-workspace", "cargo test --workspace"),
        suite("exit-scripts", "run-changed-exit-scripts"),
    ];
    let d = tempfile::tempdir().unwrap();
    let st = Store::open(d.path().join("mason.db")).unwrap();
    // A develop-side exit-scripts run carries the cache variables the check sets.
    let env = vec![
        ("MASON_EXIT_CACHE".to_string(), "1".to_string()),
        ("MASON_TASK_CACHE".to_string(), "/c".to_string()),
    ];
    for (name, log, env) in [
        ("cargo-workspace", "test a::one ... ok\n", vec![]),
        ("exit-scripts", "test s1 ... ok\n", env),
    ] {
        assert!(record_check_evidence(
            &st,
            "p",
            &def,
            def.testing.suite(name).unwrap(),
            1,
            "T",
            "run-1",
            "node-1",
            true,
            log,
            &env,
            &[],
            false,
            Path::new("."),
        ));
        let h = family_hash(&def, def.testing.suite(name).unwrap());
        let got = st.credited_all("p", &h, "T", GREEN_KIND).unwrap();
        assert_eq!(got.len(), 1, "{name}");
        // Another tree has nothing.
        assert!(st
            .credited_all("p", &h, "U", GREEN_KIND)
            .unwrap()
            .is_empty());
    }
}
