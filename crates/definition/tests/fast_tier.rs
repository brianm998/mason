// SPDX-License-Identifier: GPL-3.0-or-later

//! s509: `fast_command` is a suite key.

use mason_definition::parse;

#[test]
fn a_suite_may_declare_a_fast_command() {
    let text = "schema = 1\nstart = \"develop\"\n\n[step.develop]\ntype = \"agent\"\ncategory = \"developing\"\nnext = \"land\"\n\n[step.land]\ntype = \"landing\"\ncategory = \"landing\"\n\n[suite.unit]\ncommand = \"cargo test\"\nparser = \"tap\"\nmin_tests = 1\nlevel = \"unit\"\nfast_command = \"cargo test --lib\"\n";
    let def = parse(text).unwrap_or_else(|p| panic!("{p:?}"));
    let suite = def.testing.suite("unit").unwrap();
    assert_eq!(suite.fast_command.as_deref(), Some("cargo test --lib"));
}

// #2152: MASON's own cargo-workspace suite declares the fast tier, so a skipped batch runs unit tests.
#[test]
fn masons_own_cargo_workspace_declares_a_fast_command() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../.mason/mason.toml"
    ))
    .unwrap();
    let def = parse(&text).unwrap_or_else(|p| panic!("{p:?}"));
    let suite = def.testing.suite("cargo-workspace").unwrap();
    let fast = suite.fast_command.as_deref().unwrap_or("");
    assert!(!fast.trim().is_empty());
    assert!(fast.contains("--lib"));
}
