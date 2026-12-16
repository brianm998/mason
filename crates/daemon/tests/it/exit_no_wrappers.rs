// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2881: s452, s914, s418 and s1348 are gone, s449 no longer runs other exit scripts, and each of
//! the 18 scripts they used to call still exists and is in the plan of exactly one of ten shards.
//! Reads files and prints the plan with `MASON_EXIT_PLAN=1`; runs no exit script.

use std::path::{Path, PathBuf};
use std::process::Command;

const CALLED: [&str; 18] = [
    "s02", "s03", "s09", "s19", "s40", "s50", "s54", "s73", "s130", "s211", "s325", "s337", "s393",
    "s396", "s422", "s546", "s669", "s777",
];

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
    let s449 = std::fs::read_to_string(root().join("scripts/exit/s449.sh")).unwrap();
    assert!(!s449.contains("scripts/exit/s"), "s449 still runs scripts");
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
