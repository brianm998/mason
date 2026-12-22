// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2881: s452, s914, s418 and s1348 are gone, and each script they or s449 used to call either
//! still exists and is in the plan of exactly one of ten shards, or (with s449, which only ran cargo
//! tests) was deleted as repeating the cargo-workspace run and is recorded in
//! docs/exit-scripts/deleted-cargo-only.tsv.
//! Reads files and prints the plan with `MASON_EXIT_PLAN=1`; runs no exit script.

use std::path::{Path, PathBuf};
use std::process::Command;

const CALLED: [&str; 13] = [
    "s02", "s03", "s09", "s19", "s40", "s54", "s73", "s130", "s211", "s422", "s546", "s669", "s777",
];

/// Scripts of this set that only repeated cargo tests and are deleted.
const DELETED: [&str; 6] = ["s50", "s325", "s337", "s393", "s396", "s449"];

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
