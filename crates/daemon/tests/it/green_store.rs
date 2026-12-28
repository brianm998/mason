// SPDX-License-Identifier: GPL-3.0-or-later

//! #3124: one green store. A pass recorded on one host, or by one suite of a family, is read by
//! every other runner of the same tree. Nothing is timed; runs are recorded through the same
//! function the daemon uses for a check's run.

use mason_daemon::suites::{
    built_on_tree, evidence_hash_of, family_hash, proved_whole, record_check_evidence, GREEN_KIND,
};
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

fn def() -> Definition {
    let mut d = Definition::empty();
    d.testing.suites = vec![
        suite("cargo-workspace", "cargo test --workspace"),
        suite("cargo-unit", "cargo test --lib --bins"),
    ];
    d
}

fn store() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open(d.path().join("mason.db")).unwrap();
    (d, s)
}

fn record(
    st: &Store,
    def: &Definition,
    name: &str,
    tree: &str,
    host: &str,
    names: &[&str],
    whole: bool,
) {
    let log: String = names.iter().map(|n| format!("test {n} ... ok\n")).collect();
    assert!(record_check_evidence(
        st,
        "p",
        def,
        def.testing.suite(name).unwrap(),
        1,
        tree,
        "run-1",
        host,
        true,
        &log,
        &[],
        &[],
        whole,
        Path::new("."),
    ));
}

fn credited(st: &Store, def: &Definition, name: &str, tree: &str) -> Vec<String> {
    let h = family_hash(def, def.testing.suite(name).unwrap());
    st.credited_all("p", &h, tree, GREEN_KIND)
        .unwrap()
        .into_iter()
        .collect()
}

#[test]
fn a_node_green_is_credited_on_github_for_the_same_tree() {
    let (_d, st) = store();
    let def = def();
    record(
        &st,
        &def,
        "cargo-workspace",
        "T",
        "node-1",
        &["a::one", "a::two"],
        false,
    );
    // A GitHub run of the same suite and tree reads the node's passes.
    assert_eq!(
        credited(&st, &def, "cargo-workspace", "T"),
        vec!["a::one", "a::two"]
    );
    // A GitHub green is read the same way by a run on a node.
    record(
        &st,
        &def,
        "cargo-workspace",
        "T",
        "github",
        &["b::three"],
        false,
    );
    assert_eq!(credited(&st, &def, "cargo-workspace", "T").len(), 3);
    // Another tree has nothing.
    assert!(credited(&st, &def, "cargo-workspace", "U").is_empty());
}

#[test]
fn a_cargo_unit_green_is_credited_to_cargo_workspace() {
    let (_d, st) = store();
    let def = def();
    let (unit, ws) = (
        def.testing.suite("cargo-unit").unwrap(),
        def.testing.suite("cargo-workspace").unwrap(),
    );
    assert_ne!(evidence_hash_of(&def, unit), evidence_hash_of(&def, ws));
    assert_eq!(family_hash(&def, unit), family_hash(&def, ws));
    record(&st, &def, "cargo-unit", "T", "node-1", &["a::one"], true);
    assert_eq!(credited(&st, &def, "cargo-workspace", "T"), vec!["a::one"]);
    // The unit run's complete listing is not a workspace listing.
    assert_eq!(built_on_tree(&st, "p", &def, ws, "T"), None);
}

#[test]
fn the_build_floor_skips_a_tree_the_test_step_built() {
    let (_d, st) = store();
    let def = def();
    let ws = def.testing.suite("cargo-workspace").unwrap();
    assert_eq!(built_on_tree(&st, "p", &def, ws, "T"), None);
    // A scoped run built only what it ran.
    record(
        &st,
        &def,
        "cargo-workspace",
        "T",
        "node-1",
        &["a::one"],
        false,
    );
    assert_eq!(built_on_tree(&st, "p", &def, ws, "T"), None);
    record(
        &st,
        &def,
        "cargo-workspace",
        "T",
        "node-1",
        &["a::one", "a::two"],
        true,
    );
    assert_eq!(
        built_on_tree(&st, "p", &def, ws, "T").as_deref(),
        Some("run-1")
    );
    assert_eq!(built_on_tree(&st, "p", &def, ws, "other"), None);
}

#[test]
fn the_nightly_skips_a_tip_post_land_proved_whole() {
    let (_d, st) = store();
    let def = def();
    let names = vec!["cargo-workspace".to_string()];
    assert_eq!(proved_whole(&st, "p", &def, &names, "TIP"), None);
    // A whole run on this Mac's snapshot counts as well as GitHub's.
    record(
        &st,
        &def,
        "cargo-workspace",
        "TIP",
        "github",
        &["a::one", "a::two"],
        true,
    );
    assert_eq!(
        proved_whole(&st, "p", &def, &names, "TIP").as_deref(),
        Some("run-1")
    );
    // Every listed suite must be proved: a second suite with no listing is not.
    let two = vec!["cargo-workspace".to_string(), "cargo-unit".to_string()];
    assert_eq!(proved_whole(&st, "p", &def, &two, "TIP"), None);
    assert_eq!(proved_whole(&st, "p", &def, &names, "NEXT"), None);
    assert_eq!(proved_whole(&st, "p", &def, &[], "TIP"), None);
}
