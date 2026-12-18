// SPDX-License-Identifier: GPL-3.0-or-later
//! The reducer's production dependency rule: mason-core has no normal
//! dependencies and mason-engine only mason-core (dev-dependencies are tests only).

fn normal_deps(manifest: &str) -> Vec<String> {
    let path = format!("{}/../{manifest}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).expect("read manifest");
    let mut in_deps = false;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_deps = line == "[dependencies]";
        } else if in_deps && !line.is_empty() && !line.starts_with('#') {
            if let Some((k, _)) = line.split_once('=') {
                let k = k.trim().to_string();
                if k != "mason-workspace-hack" {
                    out.push(k);
                }
            }
        }
    }
    out.sort();
    out
}

#[test]
fn core_has_no_dependencies_and_engine_only_core() {
    assert!(normal_deps("core").is_empty());
    assert_eq!(normal_deps("engine"), vec!["mason-core".to_string()]);
}
