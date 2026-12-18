// SPDX-License-Identifier: GPL-3.0-or-later

//! s249.sh must pass when the outer exit-script run carries `MASON_EXIT_ONLY` (seen in the
//! 2026-12-18 GitHub run, where s1022 and s1039 failed on it). Runs one shell script; no timing.

use std::path::Path;
use std::process::Command;

#[test]
fn s249_passes_when_the_outer_run_carries_mason_exit_only() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("bash")
        .arg(root.join("scripts/exit/s249.sh"))
        .env("MASON_EXIT_ONLY", "scripts/exit/s02.sh scripts/exit/s10.sh")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "s249 failed:\n{stdout}\n{stderr}");
    assert!(stdout.contains("s249 OK"), "{stdout}");
}
