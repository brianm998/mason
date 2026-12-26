// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2881: s452, s914, s418 and s1348 are gone, and each script they or s449 used to call either
//! still exists and is in the plan of exactly one of ten shards, or (with s449, which only ran cargo
//! tests) was deleted as repeating the cargo-workspace run and is recorded in
//! docs/exit-scripts/deleted-cargo-only.tsv.
//! Reads files and prints the plan with `MASON_EXIT_PLAN=1`; runs no exit script.

use std::path::{Path, PathBuf};
use std::process::Command;

const CALLED: [&str; 12] = [
    "s02", "s03", "s09", "s19", "s40", "s54", "s73", "s130", "s422", "s546", "s669", "s777",
];

/// Scripts of this set that only repeated cargo tests and are deleted.
const DELETED: [&str; 7] = ["s50", "s211", "s325", "s337", "s393", "s396", "s449"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn the_wrapper_and_empty_scripts_are_gone() {
    for s in ["s452", "s914", "s418", "s1348"] {
        assert!(
            !root().join(format!("scripts/exit/{s}.sh")).exists(),
            "{s} still exists"
        );
    }
}

#[test]
fn the_deleted_cargo_only_scripts_are_gone_and_recorded() {
    let table =
        std::fs::read_to_string(root().join("docs/exit-scripts/deleted-cargo-only.tsv")).unwrap();
    for s in DELETED {
        assert!(
            !root().join(format!("scripts/exit/{s}.sh")).exists(),
            "{s} still exists"
        );
        assert!(
            table
                .lines()
                .any(|l| l.starts_with(&format!("{s}.sh\tcargo test "))),
            "{s} has no row in the deletion table"
        );
    }
}

#[test]
fn each_called_script_is_in_exactly_one_shard() {
    let mut plans = Vec::new();
    for i in 1..=10 {
        let out = Command::new("bash")
            .arg("scripts/run-exit-scripts.sh")
            .current_dir(root())
            .env("MASON_EXIT_PLAN", "1")
            .env("MASON_EXIT_SHARD", format!("{i}/10"))
            .output()
            .unwrap();
        assert!(out.status.success());
        plans.push(String::from_utf8_lossy(&out.stdout).to_string());
    }
    for s in CALLED {
        assert!(
            root().join(format!("scripts/exit/{s}.sh")).exists(),
            "{s} is missing"
        );
        let want = format!("scripts/exit/{s}.sh");
        let n = plans
            .iter()
            .filter(|p| p.lines().any(|l| l.trim().ends_with(&want)))
            .count();
        assert_eq!(n, 1, "{s} is in {n} shards");
    }
}

/// #3790: an exit script that only runs cargo tests repeats the cargo-workspace suite. A census row
/// of class `cargo-manifest` is allowed only for a script the kept list names with its reason.
#[test]
fn no_cargo_only_script_stays_unless_the_kept_list_names_it() {
    let read = |p: &str| std::fs::read_to_string(root().join(p)).unwrap();
    let kept = read("docs/exit-scripts/kept-cargo-manifest.tsv");
    let kept: Vec<&str> = kept
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("script\t"))
        .filter_map(|l| l.split('\t').next())
        .collect();
    assert!(!kept.is_empty());
    for s in &kept {
        assert!(
            root().join("scripts/exit").join(s).exists(),
            "{s} is kept but gone"
        );
    }
    for l in read("docs/exit-scripts/census.tsv").lines().skip(1) {
        let mut f = l.split('\t');
        let (script, class) = (f.next().unwrap(), f.next().unwrap());
        assert!(
            class != "cargo-manifest" || kept.contains(&script),
            "{script} only runs cargo tests; delete it or name it in kept-cargo-manifest.tsv"
        );
    }
}
