// SPDX-License-Identifier: GPL-3.0-or-later

//! #1584: scripts/cargo-only.sh answers a line from the tests the main cargo run passed, and
//! runs the others with the suite's cargo arguments. A fake `cargo` records its calls.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn helper() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/cargo-only.sh")
}

fn run(log: &str, script: &str) -> (String, String, i32) {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let git = |a: &[&str]| {
        assert!(Command::new("git")
            .args(a)
            .current_dir(d)
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q"]);
    fs::create_dir_all(d.join("scripts/exit")).unwrap();
    fs::write(d.join("scripts/exit/s1.sh"), script).unwrap();
    fs::write(d.join("run.log"), log).unwrap();
    fs::write(d.join("empty-manifest.txt"), "").unwrap();
    let bin = d.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("cargo");
    fs::write(
        &fake,
        "#!/bin/sh\necho \"$@\" >> \"$FAKE_CARGO_CALLS\"\necho 'test x::new_one ... ok'\necho 'test result: ok. 1 passed; 0 failed'\n",
    )
    .unwrap();
    Command::new("chmod").arg("+x").arg(&fake).status().unwrap();
    let calls = d.join("calls");
    let out = Command::new("bash")
        .arg(helper())
        .arg("run")
        .current_dir(d)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("FAKE_CARGO_CALLS", &calls)
        // The repository's own manifest (#2882) is not these tests' business.
        .env("MASON_CARGO_MANIFEST", d.join("empty-manifest.txt"))
        .env("MASON_CARGO_ONLY_EXTRAS", "1")
        .env("MASON_EXIT_ONLY", "scripts/exit/s1.sh")
        .env("MASON_CARGO_ONLY_RUN_LOG", d.join("run.log"))
        .env("MASON_CARGO_ONLY_CARGO_ARGS", "--config 'a.b=1'")
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        fs::read_to_string(calls).unwrap_or_default(),
        out.status.code().unwrap_or(-1),
    )
}

fn script(line: &str) -> String {
    format!("# SPDX\n# mason: cargo-only\nset -euo pipefail\n{line}\n")
}

#[test]
fn a_line_whose_tests_passed_in_the_run_is_answered_without_cargo() {
    let log = "test diag::one ... ok <0.1s>\ntest diag::two ... ok\n";
    let (out, calls, code) = run(log, &script("cargo test -p mason-daemon --test it diag::"));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("test cargo-only/s1 ... ok"), "{out}");
    assert_eq!(calls, "", "cargo must not be called");
}

#[test]
fn a_line_with_a_new_or_failed_filter_runs_cargo_with_the_suite_arguments() {
    let (out, calls, code) = run(
        "test diag::one ... ok\n",
        &script("cargo test -p mason-daemon --test it new_one"),
    );
    assert_eq!(code, 0, "{out}");
    assert!(
        calls.starts_with("test --config a.b=1 -p mason-daemon"),
        "{calls}"
    );
    // A matching test that failed in the main run is not an answer.
    let (_, calls, _) = run(
        "test diag::one ... ok\ntest diag::two ... FAILED\n",
        &script("cargo test -p mason-daemon --test it diag::"),
    );
    assert!(!calls.is_empty(), "a failed match must run");
}
