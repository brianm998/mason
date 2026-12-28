// SPDX-License-Identifier: GPL-3.0-or-later

//! #2872: an agent's check that ran a suite on GitHub leaves its passes for the test step on the
//! same tree. The runner is a fake that passes what it is told to run and reads the `skip` list
//! of `.mason/run.json`. Nothing is timed.

use mason_daemon::remote::{run_json, skip_env_value, spec_for, take_skip, SKIP_TESTS_ENV};
use mason_daemon::suites::{evidence_hash_of, record_check_evidence, GREEN_KIND};
use mason_definition::Definition;
use mason_store::Store;
use mason_testing::{ParserKind, Suite};
use std::path::Path;
use std::time::Duration;

const ALL: &[&str] = &["a::one", "a::two", "b::three"];

fn suite() -> Suite {
    let mut s = Suite::new("cargo-workspace", "cargo test", ParserKind::Regex);
    s.pass_regex = Some(r"^test (.+) \.\.\. ok$".into());
    s.fail_regex = Some(r"^test (.+) \.\.\. FAILED$".into());
    s
}

fn check(store: &Store, tree: &str, names: &[&str], whole: bool) {
    let log: String = names.iter().map(|n| format!("test {n} ... ok\n")).collect();
    assert!(record_check_evidence(
        store,
        "p",
        &Definition::empty(),
        &suite(),
        1,
        tree,
        "check-1",
        "github",
        true,
        &log,
        &[],
        &[],
        whole,
        Path::new("."),
    ));
}

/// The test step's run on `tree`: the `skip` list its runner receives, or `None` when the
/// suite is fully credited and no run is made.
fn step(store: &Store, tree: &str) -> Option<Vec<String>> {
    let h = evidence_hash_of(&Definition::empty(), &suite());
    let credited: Vec<String> = store
        .credited_all("p", &h, tree, GREEN_KIND)
        .unwrap()
        .into_iter()
        .collect();
    if let Some((n, _)) = store.test_green_run("p", &h, tree, GREEN_KIND).unwrap() {
        if credited.len() >= n && ALL.iter().all(|a| credited.iter().any(|c| c == a)) {
            return None;
        }
    }
    let mut spec = spec_for(
        "p",
        "step-1",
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
    Some(
        json["skip"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect(),
    )
}

#[test]
fn a_whole_check_leaves_the_step_nothing_to_run_and_a_scoped_one_a_skip_list() {
    let d = tempfile::tempdir().unwrap();
    let store = Store::open(d.path().join("mason.db")).unwrap();
    // A whole check of the suite: the step runs nothing on the same tree.
    check(&store, "tree-1", ALL, true);
    assert_eq!(step(&store, "tree-1"), None);
    // The base moved: another tree has nothing credited, so the step gets an empty skip list.
    assert_eq!(step(&store, "tree-2"), Some(vec![]));
    // A scoped check credits only what it ran.
    check(&store, "tree-3", &["a::one"], false);
    assert_eq!(step(&store, "tree-3"), Some(vec!["a::one".to_string()]));
}
