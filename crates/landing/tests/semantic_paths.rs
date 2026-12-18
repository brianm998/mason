// SPDX-License-Identifier: GPL-3.0-or-later

//! Struct-field overlaps must not match other types or enum variants that share the name.

use mason_landing::semantic::{against_sites, scan_literals, Site, Symbols};
use std::collections::BTreeSet;

fn sym() -> Symbols {
    let diff = "diff --git a/crates/a/src/run.rs b/crates/a/src/run.rs\n--- a/crates/a/src/run.rs\n+++ b/crates/a/src/run.rs\n@@ -1,4 +1,5 @@\n pub struct Ran {\n     pub res: u8,\n+    pub host: String,\n }\n";
    Symbols::from_diff(diff)
}

fn sites(path: &str, text: &str) -> Vec<Site> {
    let lines: Vec<(usize, bool, &str)> = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, false, l))
        .collect();
    let only: BTreeSet<String> = ["Ran".to_string()].into();
    scan_literals(path, &lines, Some(&only))
}

#[test]
fn variant_site_is_not_a_struct_site() {
    let t = "fn f() {\n    End::Ran { res, full, report };\n}\n";
    assert!(against_sites(&sym(), &sites("crates/a/src/run.rs", t)).is_empty());
    assert!(against_sites(&sym(), &sites("crates/daemon/src/z.rs", t)).is_empty());
}

#[test]
fn same_name_struct_in_another_module_is_not_reported() {
    let t = "struct Ran {\n    x: u8,\n}\nfn f() {\n    Ran { x: 1 };\n}\n";
    assert!(against_sites(&sym(), &sites("crates/b/src/other.rs", t)).is_empty());
}

#[test]
fn covmap_shaped_ran_is_not_reported() {
    let t = "pub struct Ran {\n    fns: u8,\n    files: u8,\n    reads: u8,\n}\nfn f() {\n    Ran { fns, files, reads };\n}\n";
    assert!(against_sites(&sym(), &sites("crates/daemon/src/covmap.rs", t)).is_empty());
}

#[test]
fn qualified_path_matching_the_defined_module_is_reported() {
    let t = "fn f() {\n    suites::run::Ran { res: 1 };\n}\n";
    assert_eq!(
        against_sites(&sym(), &sites("crates/daemon/src/x.rs", t)).len(),
        1
    );
}

#[test]
fn unresolvable_module_qualifier_is_not_reported() {
    let t = "fn f() {\n    other::Ran { res: 1 };\n}\n";
    assert!(against_sites(&sym(), &sites("crates/daemon/src/x.rs", t)).is_empty());
}

fn named_sites(text: &str) -> Vec<Site> {
    let lines: Vec<(usize, bool, &str)> = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, false, l))
        .collect();
    let only: BTreeSet<String> = ["ProjectCfg".to_string()].into();
    scan_literals("crates/daemon/src/x.rs", &lines, Some(&only))
}

#[test]
fn pathed_reference_return_types_are_not_literals() {
    for ret in [
        "&crate::config::ProjectCfg",
        "&mut crate::config::ProjectCfg",
        "&'a crate::config::ProjectCfg",
    ] {
        let t = format!("fn project(&self) -> {ret} {{\n    &self.x\n}}\n");
        assert!(named_sites(&t).is_empty(), "{ret}");
    }
}

#[test]
fn pathed_struct_literal_is_still_a_site() {
    let t = "fn f() {\n    crate::config::ProjectCfg { a: 1 };\n}\n";
    assert_eq!(named_sites(t).len(), 1);
}
