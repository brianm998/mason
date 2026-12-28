// SPDX-License-Identifier: GPL-3.0-or-later

//! #2871: a step run twice on one tree leaves out of the second run the tests the first run
//! passed. The runner is a fake that passes everything it is told to run and reads the `skip`
//! list of `.mason/run.json` as `scripts/test-shard.py` does. Nothing is timed.

use mason_daemon::remote::{run_json, skip_env_value, spec_for, take_skip, SKIP_TESTS_ENV};
use mason_store::Store;
use std::collections::BTreeSet;
use std::time::Duration;

const ALL: &[&str] = &["a::one", "a::two", "b::three", "b::four"];

/// One attempt of the step on `tree`: ask the store what is credited, give it to the run as
/// `skip`, let the fake runner pass the rest, and record what it passed. Returns the `skip` list
/// the runner received and the names it ran.
fn attempt(store: &Store, tree: &str, id: &str) -> (Vec<String>, Vec<String>) {
    let credited: Vec<String> = store
        .credited_all("p", "def", tree, "github")
        .unwrap()
        .into_iter()
        .collect();
    let mut spec = spec_for(
        "p",
        id,
        None,
        "cargo test",
        Duration::from_secs(60),
        &[(
            SKIP_TESTS_ENV.to_string(),
            skip_env_value("github", &credited),
        )],
        "ubuntu-latest",
        "",
    );
    spec.shard_command = Some("python3 scripts/test-shard.py".into());
    take_skip(&mut spec, "github");
    // The runner reads the run file, not the environment.
    let json: serde_json::Value = serde_json::from_str(&run_json(&spec)).unwrap();
    assert!(json["env"].get(SKIP_TESTS_ENV).is_none());
    let skip: Vec<String> = json["skip"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let ran: Vec<String> = ALL
        .iter()
        .filter(|n| !skip.iter().any(|s| s == *n))
        .map(|n| n.to_string())
        .collect();
    // Everything it ran passed: the daemon records it from the run's results.
    store
        .put_test_greens("p", "def", tree, "github", &ran, 1, 1_000)
        .unwrap();
    (skip, ran)
}

#[test]
fn the_second_run_on_a_tree_receives_the_first_runs_passed_names_as_its_skip_list() {
    let d = tempfile::tempdir().unwrap();
    let store = Store::open(d.path().join("mason.db")).unwrap();
    let (skip1, ran1) = attempt(&store, "tree-1", "r1");
    assert!(skip1.is_empty());
    assert_eq!(ran1.len(), ALL.len());
    let (skip2, ran2) = attempt(&store, "tree-1", "r2");
    let first: BTreeSet<_> = ran1.iter().collect();
    let second: BTreeSet<_> = skip2.iter().collect();
    assert_eq!(
        second, first,
        "the skip list is exactly what the first run passed"
    );
    assert!(ran2.is_empty(), "nothing is left to run");
    // A new commit is a new tree: nothing is credited to it.
    let (skip3, ran3) = attempt(&store, "tree-2", "r3");
    assert!(skip3.is_empty());
    assert_eq!(ran3.len(), ALL.len());
}

#[test]
fn a_test_seen_red_on_the_tree_runs_again() {
    let d = tempfile::tempdir().unwrap();
    let store = Store::open(d.path().join("mason.db")).unwrap();
    attempt(&store, "tree-1", "r1");
    store
        .put_test_reds("p", "def", "tree-1", &["b::four".to_string()], 2_000)
        .unwrap();
    let (skip, ran) = attempt(&store, "tree-1", "r2");
    assert_eq!(skip.len(), ALL.len() - 1);
    assert_eq!(ran, vec!["b::four".to_string()]);
}
