// SPDX-License-Identifier: GPL-3.0-or-later

//! The `windows-check` suite (#2648): run by each task's test step and the landing tier on a
//! Windows runner, and the impact map selects it for Rust and manifest changes but not for docs.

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
fn windows_check_runs_in_each_test_step_and_in_landing_on_windows() {
    let d = read(".mason/mason.toml");
    let s = &d["suite"]["windows-check"];
    // Its own level, bound to the test step and not to development (2026-12-15).
    let level = s["level"].as_str().unwrap();
    assert_eq!(level, "portability");
    let when: Vec<&str> = d["binding"][level]["when"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(when, ["test_step"]);
    assert!(d["step"]["test"]["suites"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some("windows-check")));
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
