// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Decision 2657: a script whose `cargo test` call runs no test is red, in both exit-script
//! runners. A fake `cargo` stands in for the real one; the runners put the shim written by
//! `scripts/cargo-only.sh shim` in front of it, so every cargo line of every script is checked.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn scripts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts")
}

const ZERO: &str = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 122 filtered out\n";
const TWO: &str = "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n";

/// A scratch repo with the runners, a fake cargo that prints the file named by its last
/// argument (and fails with 101 for `bad`), and the given scripts.
struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    path: String,
}

fn fixture(scripts: &[(&str, &str)]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_path_buf();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&d)
        .status()
        .unwrap()
        .success());
    fs::create_dir_all(d.join("scripts/exit")).unwrap();
    for f in [
        "run-exit-scripts.sh",
        "run-changed-exit-scripts.sh",
        "cargo-only.sh",
    ] {
        fs::copy(scripts_dir().join(f), d.join("scripts").join(f)).unwrap();
    }
    for (n, body) in scripts {
        fs::write(
            d.join(format!("scripts/exit/{n}.sh")),
            format!("#!/usr/bin/env bash\nset -euo pipefail\n{body}\n"),
        )
        .unwrap();
    }
    fs::create_dir_all(d.join("fakebin")).unwrap();
    fs::create_dir_all(d.join("out")).unwrap();
    fs::write(d.join("out/zero"), ZERO).unwrap();
    fs::write(d.join("out/two"), TWO).unwrap();
    fs::write(
        d.join("out/bad"),
        "test result: FAILED. 0 passed; 1 failed\n",
    )
    .unwrap();
    let cargo = d.join("fakebin/cargo");
    fs::write(
        &cargo,
        format!(
            "#!/bin/sh\nfor a; do last=$a; done\nif [ -f \"{o}/$last\" ]; then cat \"{o}/$last\"; else echo \"fake cargo $*\"; fi\n[ \"$last\" = bad ] && exit 101\nexit 0\n",
            o = d.join("out").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        d.join("fakebin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    Fixture {
        root: d,
        _dir: dir,
        path,
    }
}

impl Fixture {
    /// (stdout, stderr) of the plain runner.
    fn run_all(&self) -> (String, String) {
        let o = Command::new("bash")
            .arg(self.root.join("scripts/run-exit-scripts.sh"))
            .current_dir(&self.root)
            .env("PATH", &self.path)
            .env("MASON_EXIT_FALLBACK", "1")
            .output()
            .unwrap();
        (
            String::from_utf8_lossy(&o.stdout).into(),
            String::from_utf8_lossy(&o.stderr).into(),
        )
    }

    /// stdout of the changed-scripts runner over every script.
    fn run_changed(&self) -> String {
        let only = fs::read_dir(self.root.join("scripts/exit"))
            .unwrap()
            .map(|e| format!("scripts/exit/{}", e.unwrap().file_name().to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        let o = Command::new("bash")
            .arg(self.root.join("scripts/run-changed-exit-scripts.sh"))
            .current_dir(&self.root)
            .env("PATH", &self.path)
            .env("MASON_EXIT_ONLY", only)
            .env_remove("MASON_EXIT_SHARD")
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).into()
    }
}

#[test]
fn a_cargo_test_line_that_runs_no_test_fails_in_both_runners() {
    let f = fixture(&[("s101", "cargo test -q -p x zero")]);
    let (out, err) = f.run_all();
    assert!(err.contains("FAILED: scripts/exit/s101.sh"), "{out}\n{err}");
    assert!(
        err.contains("cause s101:") && err.contains("MASON-VACUOUS"),
        "{err}"
    );
    let out = f.run_changed();
    assert!(out.contains("FAIL s101"), "{out}");
    assert!(out.contains("MASON-VACUOUS"), "{out}");
}

#[test]
fn a_cargo_test_line_that_runs_tests_passes_in_both_runners() {
    let f = fixture(&[("s101", "cargo test -q -p x two")]);
    let (out, err) = f.run_all();
    assert!(!err.contains("FAILED"), "{out}\n{err}");
    let out = f.run_changed();
    assert!(out.contains("PASS s101") && !out.contains("FAIL"), "{out}");
}

#[test]
fn the_check_is_per_line_not_per_script() {
    let f = fixture(&[("s101", "cargo test -q -p x two\ncargo test -q -p x zero")]);
    let (out, err) = f.run_all();
    assert!(err.contains("FAILED: scripts/exit/s101.sh"), "{out}\n{err}");
    let out = f.run_changed();
    assert!(out.contains("FAIL s101"), "{out}");
}

#[test]
fn other_cargo_calls_pass_through_and_a_failing_test_keeps_its_status() {
    let f = fixture(&[(
        "s101",
        "cargo build -p x\ncargo test --no-run -p x\ncargo test -p x --lib -- --list\n\
         rc=0; cargo test -p x bad || rc=$?\necho \"rc=$rc\" >> \"$PWD/rc.log\"",
    )]);
    let (out, err) = f.run_all();
    assert!(!err.contains("FAILED"), "{out}\n{err}");
    assert_eq!(
        fs::read_to_string(f.root.join("rc.log")).unwrap(),
        "rc=101\n"
    );
    let out = f.run_changed();
    assert!(out.contains("PASS s101"), "{out}");
}
