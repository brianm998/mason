// SPDX-License-Identifier: GPL-3.0-or-later

//! Docs and client files stop selecting cargo tests (decision 2917). Reads MASON's own impact map.

use mason_daemon::affected::reads_none;
use mason_definition::parse;
use mason_testing::Selection;

fn pick(paths: &[&str]) -> Vec<String> {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../.mason/mason.toml"
    ))
    .unwrap();
    let d = parse(&text).unwrap();
    let all = d.step("test").unwrap().suites.clone();
    let p: Vec<String> = paths.iter().map(|s| s.to_string()).collect();
    match d.testing.impact.select(&p, &all) {
        Selection::Some(v) => v,
        Selection::All => all,
    }
}

#[test]
fn a_docs_only_change_selects_no_cargo_suite() {
    let got = pick(&["docs/stages/s1.md", "docs/decisions/0001-x.md", "README.md"]);
    assert!(!got.is_empty());
    for s in &got {
        assert!(!s.starts_with("cargo"), "{got:?}");
    }
    assert!(got.contains(&"guards".to_string()), "{got:?}");
}

#[test]
fn the_smoke_set_is_skipped_when_no_rust_path_changed() {
    // The smoke set runs inside `cargo-workspace`; a change without a Rust or Cargo path never
    // selects it, so the `it` binary is not built.
    for paths in [&["docs/x.md"][..], &["clients/swift/Sources/A.swift"]] {
        assert!(
            !pick(paths).contains(&"cargo-workspace".to_string()),
            "{paths:?}"
        );
    }
    assert!(pick(&["crates/daemon/src/lib.rs"]).contains(&"cargo-workspace".to_string()));
    assert!(pick(&["Cargo.toml"]).contains(&"cargo-workspace".to_string()));
}

#[test]
fn a_client_only_day_does_not_start_the_rust_nightly() {
    let files = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(reads_none(&files(&[
        "clients/swift/Sources/A.swift",
        "clients/compose/app/B.kt",
        "docs/x.md"
    ])));
    // A shared input a cargo test reads (`include_str!`) still counts.
    assert!(!reads_none(&files(&["clients/tokens.toml"])));
    assert!(!reads_none(&files(&["crates/core/src/lib.rs"])));
}

#[test]
fn a_doc_a_cargo_test_reads_selects_cargo_workspace() {
    for f in [
        "docs/landing-steps.md",
        "docs/migrations/star/.mason/mason.toml",
        "docs/examples/mason-self.project.toml",
        "docs/examples/plugins/notice-demo/notice.py",
    ] {
        assert!(pick(&[f]).contains(&"cargo-workspace".to_string()), "{f}");
    }
    assert!(!pick(&["docs/x.md"]).contains(&"cargo-workspace".to_string()));
}
