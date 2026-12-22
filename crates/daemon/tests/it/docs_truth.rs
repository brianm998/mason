// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2422: the documents say what is true. The root DESIGN.md is gone, SECURITY.md names a
//! branch that exists, every Part 22 claim names the paths that enforce it (or says it is not yet
//! true), and no comment says the landing batch runs the whole workspace. No timing assertions.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn root_design_is_absent_or_a_short_pointer() {
    let p = root().join("DESIGN.md");
    if p.exists() {
        let text = std::fs::read_to_string(p).unwrap();
        assert!(
            text.lines().count() <= 5,
            "root DESIGN.md must be a pointer"
        );
        assert!(text.contains("docs/DESIGN.md"));
    }
}

#[test]
fn security_md_names_no_main_branch() {
    assert!(!read("SECURITY.md").contains("`main`"));
}

#[test]
fn every_threat_row_names_existing_paths_or_is_not_yet_true() {
    let design = read("docs/DESIGN.md");
    let at = design
        .find("| Threat | Answer | Enforced by |")
        .expect("Part 22 table");
    let mut rows = 0;
    for line in design[at..].lines().skip(2) {
        if !line.starts_with('|') {
            break;
        }
        rows += 1;
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        assert_eq!(cells.len(), 3, "row needs three cells: {line}");
        let enforced = cells[2];
        assert!(!enforced.is_empty(), "empty Enforced by cell: {line}");
        if enforced.starts_with("**not yet true**") {
            continue;
        }
        let paths: Vec<&str> = enforced
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|t| t.contains('/') || t.ends_with(".toml"))
            .collect();
        assert!(!paths.is_empty(), "no path in: {line}");
        for p in paths {
            assert!(root().join(p).exists(), "{p} does not exist (row: {line})");
        }
    }
    assert!(rows >= 10, "table not read: {rows} rows");
}

#[test]
fn the_readme_and_install_guide_do_not_say_nothing_is_released() {
    for f in ["README.md", "docs/install.md"] {
        let text = read(f).split_whitespace().collect::<Vec<_>>().join(" ");
        for phrase in [
            "no published release yet",
            "no real release exists yet",
            "No release is signed yet",
        ] {
            assert!(!text.contains(phrase), "{f} still says {phrase:?}");
        }
    }
}

#[test]
fn no_comment_says_the_landing_batch_runs_the_whole_workspace() {
    for f in ["crates/daemon/src/affected.rs", ".mason/mason.toml"] {
        let text = read(f);
        for phrase in [
            "landing batch runs the whole workspace",
            "runs once per landing batch",
            "the landing batch runs it whole",
        ] {
            assert!(!text.contains(phrase), "{f} still says {phrase:?}");
        }
    }
}
