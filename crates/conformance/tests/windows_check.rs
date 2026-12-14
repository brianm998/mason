// SPDX-License-Identifier: GPL-3.0-or-later

//! The `windows-check` suite (#2648): defined in the landing tier with a Windows runner, and
//! the impact map selects it for Rust and manifest changes but not for docs.

use std::path::PathBuf;

fn read(rel: &str) -> toml_edit::DocumentMut {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    std::fs::read_to_string(p).unwrap().parse().unwrap()
}

fn selects(doc: &toml_edit::DocumentMut, glob: &str) -> bool {
    doc["impact"][glob]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("windows-check")))
}

#[test]
fn windows_check_is_a_landing_suite_on_windows() {
    let d = read(".mason/mason.toml");
    let s = &d["suite"]["windows-check"];
    assert_eq!(s["level"].as_str(), Some("landing"));
    assert!(s["runs_on"].as_str().unwrap().starts_with("windows"));
    assert!(s["command"]
        .as_str()
        .unwrap()
        .contains("cargo check --workspace --all-targets"));
    let l = read(".mason/landing.toml");
    let tiers = l["tier"].as_array_of_tables().unwrap();
    assert!(tiers.iter().any(|t| t["suites"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("windows-check")))));
}

#[test]
fn windows_check_selected_for_rust_not_docs() {
    let d = read(".mason/mason.toml");
    for g in ["crates/**", "Cargo.*"] {
        assert!(selects(&d, g), "{g} must select windows-check");
    }
    for g in ["docs/**", "**/*.md", "scripts/*.sh", "scripts/exit/**"] {
        assert!(!selects(&d, g), "{g} must not select windows-check");
    }
}
