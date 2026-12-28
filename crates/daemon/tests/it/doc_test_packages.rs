// SPDX-License-Identifier: GPL-3.0-or-later

//! `.mason/doc-test-packages.txt` lists exactly the packages that have a Rust doc test (#2894).
//!
//! The sharded test run (`scripts/test-shard.py`) runs doc tests only in the listed packages, so a
//! package with a doc test that is missing from the list would silently lose it.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// True for a fence info string rustdoc compiles or lists as a Rust test.
fn is_rust_info(info: &str) -> bool {
    let first = info.split([',', ' ', '\t']).next().unwrap_or("");
    first.is_empty()
        || [
            "rust",
            "no_run",
            "should_panic",
            "compile_fail",
            "ignore",
            "edition",
        ]
        .iter()
        .any(|k| first.starts_with(k))
}

/// Whether the file holds a `///` or `//!` fence that is a Rust doc test. A fence opens and the
/// next one closes: only opening fences are judged. Lines that do not start with the comment
/// marker (string literals in tests) are skipped.
fn has_doc_test(text: &str) -> bool {
    let mut open = false;
    for line in text.lines() {
        let t = line.trim_start();
        let Some(body) = t.strip_prefix("///").or_else(|| t.strip_prefix("//!")) else {
            continue;
        };
        let Some(info) = body.trim_start().strip_prefix("```") else {
            continue;
        };
        if open {
            open = false;
        } else {
            open = true;
            if is_rust_info(info.trim()) {
                return true;
            }
        }
    }
    false
}

fn package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_package = l == "[package]";
        } else if in_package {
            if let Some(v) = l.strip_prefix("name") {
                let v = v.trim_start().strip_prefix('=')?.trim();
                return Some(v.trim_matches('"').to_string());
            }
        }
    }
    None
}

#[test]
fn doc_test_package_list_matches_the_sources() {
    let root = root();
    let mut found = BTreeSet::new();
    let mut members = BTreeSet::new();
    for e in fs::read_dir(root.join("crates")).unwrap() {
        let dir = e.unwrap().path();
        let Ok(manifest) = fs::read_to_string(dir.join("Cargo.toml")) else {
            continue;
        };
        let Some(name) = package_name(&manifest) else {
            continue;
        };
        members.insert(name.clone());
        if !dir.join("src/lib.rs").exists() {
            continue;
        }
        let mut files = Vec::new();
        rs_files(&dir.join("src"), &mut files);
        if files
            .iter()
            .any(|f| has_doc_test(&fs::read_to_string(f).unwrap()))
        {
            found.insert(name);
        }
    }
    let list = fs::read_to_string(root.join(".mason/doc-test-packages.txt")).unwrap();
    let lines: Vec<&str> = list
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut sorted = lines.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(lines, sorted, "the list must be sorted, without duplicates");
    let listed: BTreeSet<String> = lines.iter().map(|s| s.to_string()).collect();
    assert_eq!(
        listed, found,
        "packages with a Rust doc test and the lines of the list differ"
    );
    for n in &listed {
        assert!(members.contains(n), "{n} is not a workspace member");
    }
}

#[test]
fn fence_rules_match_rustdoc() {
    assert!(has_doc_test("/// ```\n/// x\n/// ```\n"));
    assert!(has_doc_test("//! ```rust\n//! x\n//! ```\n"));
    assert!(has_doc_test("    /// ```no_run\n    /// x\n    /// ```\n"));
    assert!(!has_doc_test("/// ```text\n/// x\n/// ```\n"));
    assert!(!has_doc_test("/// ```toml\n/// a = 1\n/// ```\n"));
    assert!(!has_doc_test("let s = \"/// ```\\nx\";\n"));
}
