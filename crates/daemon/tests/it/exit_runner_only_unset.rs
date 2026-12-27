// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Stage s3940: the changed-exit-scripts runner reads `MASON_EXIT_ONLY` and passes it to no
//! script, so a script that drives the runner in a scratch repository (s843) selects its own list.

use std::path::Path;
use std::process::Command;

#[test]
fn a_script_the_runner_starts_does_not_see_exit_only() {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap()
        .success());
    std::fs::create_dir_all(root.join("scripts/exit")).unwrap();
    for f in ["run-changed-exit-scripts.sh", "cargo-only.sh"] {
        std::fs::copy(scripts.join(f), root.join("scripts").join(f)).unwrap();
    }
    std::fs::write(
        root.join("scripts/exit/sA.sh"),
        "#!/usr/bin/env bash\necho \"${MASON_EXIT_ONLY-unset}\" > seen\n",
    )
    .unwrap();
    let out = Command::new("bash")
        .arg("scripts/run-changed-exit-scripts.sh")
        .current_dir(root)
        .env("MASON_EXIT_ONLY", "scripts/exit/sA.sh")
        .env_remove("MASON_EXIT_SHARD")
        .env_remove("MASON_CARGO_RUN_LOG")
        .env_remove("MASON_CARGO_ONLY_PASSED")
        .env_remove("MASON_CARGO_ONLY_DEFER")
        .env_remove("MASON_EXIT_CACHE")
        .env_remove("MASON_RUN_BUDGET_S")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("PASS sA"),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let seen = std::fs::read_to_string(root.join("seen")).unwrap();
    assert_eq!(seen.trim(), "unset");
}
