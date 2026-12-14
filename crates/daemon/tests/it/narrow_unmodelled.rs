// SPDX-License-Identifier: GPL-3.0-or-later

//! Decision 2335: what the coverage map cannot follow (a re-export swapped, a new source file)
//! runs the package whole with its dependents' test targets, where it used to select nothing.

use mason_daemon::affected::{select_with, Old, Pick, Pkg, TestTarget};
use mason_daemon::covmap::CoverageMap;
use mason_daemon::covtext::{fn_hashes, residue_hash};
use std::collections::{BTreeMap, BTreeSet};

const LIB: &str = "crates/callee/src/lib.rs";
const IMP_A: &str = "crates/callee/src/imp_a.rs";
const TEST: &str = "crates/caller/tests/uses.rs";

fn pkgs() -> Vec<Pkg> {
    vec![
        Pkg {
            name: "callee".into(),
            dir: "crates/callee".into(),
            deps: vec![],
            lib: Some("callee".into()),
            bins: vec![],
            tests: vec![],
        },
        Pkg {
            name: "caller".into(),
            dir: "crates/caller".into(),
            deps: vec!["callee".into()],
            lib: Some("caller".into()),
            bins: vec![],
            tests: vec![TestTarget {
                name: "uses".into(),
                src: TEST.into(),
            }],
        },
    ]
}

fn base() -> BTreeMap<String, String> {
    [
        (LIB, "pub use imp_a::f;\n"),
        (IMP_A, "pub fn f() {\n    1;\n}\n"),
        (TEST, "#[test]\nfn t_uses() {\n    callee::f();\n}\n"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

fn map(base: &BTreeMap<String, String>) -> CoverageMap {
    let mut m = CoverageMap::new("abcdef0123456", 1);
    for b in ["callee/lib", "caller/lib", "caller/uses"] {
        m.bins.insert(b.into(), String::new());
    }
    let fns: BTreeSet<String> = [format!("{IMP_A}::f"), format!("{TEST}::t_uses")]
        .into_iter()
        .collect();
    for k in &fns {
        let (file, f) = k.rsplit_once("::").unwrap();
        m.fn_hashes.insert(k.clone(), fn_hashes(&base[file])[f]);
    }
    m.insert_test("caller/uses", "t_uses", &fns, &BTreeSet::new());
    for (f, t) in base {
        m.file_hashes.insert(f.clone(), residue_hash(t));
    }
    m
}

fn pick(files: &BTreeMap<String, String>, changed: &[&str]) -> Pick {
    let base = base();
    let m = map(&base);
    let changed: Vec<String> = changed.iter().map(|s| s.to_string()).collect();
    let all: Vec<String> = files.keys().cloned().collect();
    let old = |p: &str| match base.get(p) {
        Some(t) => Old::Text(t.clone()),
        None => Old::Absent,
    };
    select_with(
        &pkgs(),
        &changed,
        &all,
        &|p| files.get(p).cloned(),
        &old,
        "x",
        Some(&m),
        None,
        true,
    )
}

#[test]
fn swapping_a_reexport_selects_the_callers_test_target() {
    let mut files = base();
    files.insert(LIB.into(), "pub use imp_b::f;\n".into());
    let Pick::Some(g) = pick(&files, &[LIB]) else {
        panic!("not a narrowed pick")
    };
    assert!(g["callee"].whole);
    assert!(g["caller"].tests.contains("uses"), "{g:?}");
}

#[test]
fn a_new_source_file_selects_its_package() {
    let mut files = base();
    files.insert(
        "crates/callee/src/extra.rs".into(),
        "pub fn e() {}\n".into(),
    );
    let Pick::Some(g) = pick(&files, &["crates/callee/src/extra.rs"]) else {
        panic!("not a narrowed pick")
    };
    assert!(g["callee"].whole, "{g:?}");
}

#[test]
fn a_comment_alone_selects_nothing() {
    let mut files = base();
    files.insert(LIB.into(), "// note\npub use imp_a::f;\n".into());
    assert_eq!(pick(&files, &[LIB]), Pick::Some(BTreeMap::new()));
}
