// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Stage s3251: s249 drives the exit runner by a selection file, so an inherited
//! `MASON_EXIT_ONLY` (as the CI check command sets) must not reach it.

use std::path::Path;
use std::process::Command;

#[test]
fn the_runner_self_test_passes_when_exit_only_is_inherited() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("bash")
        .arg(root.join("scripts/exit/s249.sh"))
        .current_dir(&root)
        .env(
            "MASON_EXIT_ONLY",
            "scripts/exit/s02.sh scripts/exit/s1039.sh",
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
