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
    for f in [
        "crates/daemon/src/affected.rs",
        ".mason/mason.toml",
        ".mason/landing.toml",
        ".mason/smoke-tests.txt",
    ] {
        // Comment markers dropped and lines joined: a claim may wrap.
        let text = read(f)
            .lines()
            .flat_map(|l| {
                l.trim_start()
                    .trim_start_matches(['#', '/', '!'])
                    .split_whitespace()
            })
            .collect::<Vec<_>>()
            .join(" ");
        for phrase in [
            "suite runs here, once per batch",
            "landing batch runs the whole workspace",
            "runs once per landing batch",
            "the landing batch runs it whole",
        ] {
            assert!(!text.contains(phrase), "{f} still says {phrase:?}");
        }
    }
}

const REVIEW: &str = "docs/security-review.md";

/// The text of the `## <name>` section of the review.
fn section(review: &str, name: &str) -> String {
    let head = format!("\n## {name}\n");
    let at = review.find(&head).unwrap_or_else(|| panic!("no {name}"));
    let rest = &review[at + head.len()..];
    rest[..rest.find("\n## ").unwrap_or(rest.len())].to_string()
}

#[test]
fn security_review_records_scope_commit_and_each_finding() {
    let review = read(REVIEW);
    let scope = section(&review, "Scope");
    assert!(scope.contains("2026-12-22"), "no date in the scope");
    let commit = scope
        .lines()
        .find(|l| l.starts_with("- Commit: `"))
        .and_then(|l| l.split('`').nth(1))
        .expect("the commit reviewed");
    assert!(commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(!section(&review, "Not examined").trim().is_empty());
    let findings = section(&review, "Findings");
    let each: Vec<&str> = findings.split("\n### ").skip(1).collect();
    assert!(!each.is_empty());
    for f in each {
        for field in [
            "- Severity: ",
            "- Attacker starts: ",
            "- Where: `",
            "- Decision: ",
        ] {
            assert!(f.contains(&format!("\n{field}")), "no {field} in: {f}");
        }
    }
}

#[test]
fn security_review_withholds_unfixed_findings() {
    let withheld = section(&read(REVIEW), "Withheld");
    // A withheld entry is a number and a severity: no file, line or mechanism.
    for line in withheld.lines().filter(|l| l.contains("SR-")) {
        let ok = ["High", "Medium", "Low"].iter().any(|s| {
            line.strip_prefix("- SR-")
                .and_then(|r| r.strip_suffix(&format!(" ({s}): withheld")))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
        assert!(ok, "a withheld entry says more than it may: {line}");
    }
}

#[test]
fn readme_links_the_security_review() {
    let readme = read("README.md");
    let flat = readme.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(!flat.contains("There has been no security review"));
    assert!(flat.contains("(docs/security-review.md) on 2026-12-22"));
    assert!(flat.contains("not an outside audit"));
}
