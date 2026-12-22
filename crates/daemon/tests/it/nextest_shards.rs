// SPDX-License-Identifier: GPL-3.0-or-later

//! A shard of the cargo-workspace suite runs the archive the build job made (#3347, decision
//! 3137). A stand-in `cargo` on PATH records what it was asked, so neither cargo nor nextest runs.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn an_archive_shard_runs_its_hash_partition_and_finds_helper_binaries() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/nextest-run.py");
    let d = tempfile::tempdir().unwrap();
    let prebuilt = d.path().join("prebuilt");
    std::fs::create_dir_all(prebuilt.join("helpers")).unwrap();
    std::fs::write(prebuilt.join("tests.tar.zst"), b"archive").unwrap();
    std::fs::write(prebuilt.join("helpers/fake-claude"), b"helper").unwrap();
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = d.path().join("cargo.log");
    let stub = bin.join("cargo");
    std::fs::write(
        &stub,
        format!(
            "#!/bin/sh\necho \"$MASON_TEST_HELPERS_BUILT $*\" >> '{}'\n\
             echo '        PASS [   0.250s] mason-daemon::it a::b'\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let target = d.path().join("target");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let out = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .args(["--shard", "2", "--shards", "4", "--run-json"])
        .arg(d.path().join("no-run.json"))
        .args(["--", "cargo", "test", "-p", "mason-daemon", "--test", "it"])
        .env("PATH", path)
        .env("MASON_PREBUILT", &prebuilt)
        .env("CARGO_TARGET_DIR", &target)
        .current_dir(d.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{text}{}", String::from_utf8_lossy(&out.stderr));
    let ran = std::fs::read_to_string(&log).unwrap();
    assert_eq!(ran.lines().count(), 1, "one nextest run, no build: {ran}");
    assert!(ran.starts_with("1 nextest run "), "helpers flagged as built: {ran}");
    assert!(ran.contains("--no-fail-fast"), "{ran}");
    assert!(ran.contains("--partition hash:2/4"), "{ran}");
    assert!(
        ran.contains(&format!("--archive-file {}", prebuilt.join("tests.tar.zst").display())),
        "{ran}"
    );
    assert!(ran.contains("package(=mason-daemon)") && ran.contains("binary(=it)"), "{ran}");
    // The helper the archive's tests start is where they look for it.
    assert_eq!(std::fs::read(target.join("debug/fake-claude")).unwrap(), b"helper");
    assert!(text.contains("test a::b ... ok <0.250s>"), "{text}");
    assert!(text.contains("test-shard: shard 2 of 4: 1 executables, 1 listed tests"), "{text}");
}

#[test]
fn doc_tests_run_by_one_well_formed_cargo_command() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/nextest-run.py");
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join(".mason")).unwrap();
    std::fs::write(d.path().join(".mason/doc-test-packages.txt"), "with-docs\n").unwrap();
    let bin = d.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = d.path().join("cargo.log");
    let stub = bin.join("cargo");
    std::fs::write(
        &stub,
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let out = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .args(["--shard", "1", "--shards", "1", "--", "cargo", "test"])
        .args(["--workspace", "--config", "x=1", "--"])
        .args(["-Z", "unstable-options", "--report-time"])
        .env("PATH", path)
        .env_remove("MASON_PREBUILT")
        .env_remove("MASON_EMIT_MANIFEST")
        .current_dir(d.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let ran = std::fs::read_to_string(&log).unwrap();
    let docs: Vec<&str> = ran.lines().filter(|l| l.contains("--doc")).collect();
    assert_eq!(
        docs,
        ["test -p with-docs --doc -- -Z unstable-options --report-time"],
        "{ran}"
    );
}
