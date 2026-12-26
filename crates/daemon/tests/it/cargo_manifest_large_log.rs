// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3725 (decision 3433): `cargo-only.sh manifest` answers a row from a cargo run log far larger
//! than a pipe buffer, where the matching name comes early.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// Runs `cargo-only.sh manifest s9001` with one row for `filter` over a large log that starts with
/// `first`. Returns (exit ok, stdout, cargo was called).
fn run(filter: &str, first: &str) -> (bool, String, bool) {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(d)
        .status()
        .unwrap()
        .success());
    fs::create_dir_all(d.join("scripts/exit")).unwrap();
    fs::create_dir_all(d.join("fakebin")).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/cargo-only.sh");
    fs::copy(script, d.join("scripts/cargo-only.sh")).unwrap();
    fs::write(d.join("scripts/exit/s9001.sh"), "#!/usr/bin/env bash\n").unwrap();
    let manifest = d.join("manifest.txt");
    fs::write(&manifest, format!("s9001 mason-daemon --lib {filter}\n")).unwrap();
    let mut log = format!("{first}\n");
    for i in 0..20_000 {
        log.push_str(&format!(
            "test filler::tests::a_test_number_{i:05} ... ok\n"
        ));
    }
    assert!(log.len() > 64 * 1024);
    fs::write(d.join("cargo.log"), log).unwrap();
    let cargo = d.join("fakebin/cargo");
    fs::write(&cargo, "#!/bin/sh\ntouch \"$0.called\"\nexit 1\n").unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let o = Command::new("bash")
        .args(["scripts/cargo-only.sh", "manifest", "s9001"])
        .current_dir(d)
        .env(
            "PATH",
            format!(
                "{}:{}",
                d.join("fakebin").display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("MASON_CARGO_MANIFEST", &manifest)
        .env("MASON_CARGO_ONLY_RUN_LOG", d.join("cargo.log"))
        .env_remove("MASON_CARGO_RUN_LOG")
        .output()
        .unwrap();
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into(),
        d.join("fakebin/cargo.called").exists(),
    )
}

#[test]
fn an_early_match_in_a_large_log_passes_the_row() {
    let (ok, out, called) = run("early_name::", "test early_name::tests::first ... ok");
    assert!(ok, "{out}");
    assert!(out.contains("test cargo-manifest/s9001 ... ok"), "{out}");
    assert!(!called);
}

#[test]
fn a_large_log_still_refuses_an_absent_failed_or_ignored_name() {
    for (filter, first) in [
        ("absent_name::", "test early_name::tests::first ... ok"),
        ("early_name::", "test early_name::tests::first ... FAILED"),
        ("early_name::", "test early_name::tests::first ... ignored"),
    ] {
        let (ok, out, _) = run(filter, first);
        assert!(!ok, "{first}: {out}");
        assert!(out.contains("MASON-CARGO-ONLY s9001 FAILED"), "{out}");
    }
}
