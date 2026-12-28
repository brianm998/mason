// SPDX-License-Identifier: GPL-3.0-or-later

//! #2893: a landing batch's rerun on the same tree. The runner is a fake that passes what it is
//! told to run, except the names in `red`, and reads the `skip` list of `.mason/run.json` as
//! `scripts/test-shard.py` does. Nothing is timed.

use mason_daemon::remote::{run_json, skip_env_value, spec_for, take_skip, SKIP_TESTS_ENV};
use mason_store::Store;
use std::collections::BTreeSet;
use std::time::Duration;

const ALL: &[&str] = &["a::one", "a::two", "b::three", "b::four"];

/// One verification of the batch on `tree`: the store's credit goes to the run as `skip`, the
/// fake runner runs the rest, and the passes and the reds are recorded as the daemon does.
fn verify(store: &Store, tree: &str, id: &str, red: &[&str]) -> (Vec<String>, Vec<String>) {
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
    let json: serde_json::Value = serde_json::from_str(&run_json(&spec)).unwrap();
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
    let (failed, passed): (Vec<String>, Vec<String>) =
        ran.into_iter().partition(|n| red.contains(&n.as_str()));
    store
        .put_test_greens("p", "def", tree, "github", &passed, 1, 1_000)
        .unwrap();
    store
        .put_test_reds("p", "def", tree, &failed, 1_000)
        .unwrap();
    (skip, [passed, failed].concat())
}

#[test]
fn the_rerun_of_a_red_batch_skips_the_first_runs_passes_minus_its_failures() {
    let d = tempfile::tempdir().unwrap();
    let store = Store::open(d.path().join("mason.db")).unwrap();
    let (skip1, ran1) = verify(&store, "batch-tree", "b1", &["b::four"]);
    assert!(skip1.is_empty());
    assert_eq!(ran1.len(), ALL.len());
    let (skip2, ran2) = verify(&store, "batch-tree", "b1-r1x", &[]);
    let expected: BTreeSet<String> = ALL
        .iter()
        .filter(|n| **n != "b::four")
        .map(|n| n.to_string())
        .collect();
    assert_eq!(skip2.into_iter().collect::<BTreeSet<_>>(), expected);
    assert_eq!(
        ran2,
        vec!["b::four".to_string()],
        "only the failed test runs again"
    );
    // A rung on another tree credits nothing.
    let (skip3, ran3) = verify(&store, "fix-tree", "b1-fix", &[]);
    assert!(skip3.is_empty());
    assert_eq!(ran3.len(), ALL.len());
}
