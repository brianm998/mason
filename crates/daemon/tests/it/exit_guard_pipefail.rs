// SPDX-License-Identifier: GPL-3.0-or-later

//! The exit-script guard reads a whole script: a match near the start of a large one must not break
//! the pipe it is read through and turn into "no match" (s3856).

use std::path::Path;
use std::process::{Command, Output};

/// Runs the guard over one script: `head`, far more code than a pipe buffer holds, then `tail`.
fn guard(head: &str, tail: &str) -> Output {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = tempfile::tempdir().expect("tempdir");
    let d = tmp.path();
    std::fs::create_dir_all(d.join("scripts/exit")).unwrap();
    std::fs::create_dir_all(d.join("crates/x")).unwrap();
    std::fs::write(d.join("crates/x/Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    std::fs::copy(
        root.join("scripts/check-exit-guards.sh"),
        d.join("scripts/check-exit-guards.sh"),
    )
    .unwrap();
    let filler = ": filler line that the guard has no rule for\n".repeat(8000);
    std::fs::write(
        d.join("scripts/exit/s1.sh"),
        format!("{head}{filler}{tail}"),
    )
    .unwrap();
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(d)
        .status()
        .expect("git");
    assert!(git.success());
    Command::new("bash")
        .arg("scripts/check-exit-guards.sh")
        .current_dir(d)
        .output()
        .expect("bash")
}

#[test]
fn large_script_with_early_guard_token_passes() {
    // The tokens come first and the commands last: the command checks read everything, and the
    // token checks match at once.
    let out = guard(
        "[ -n \"${MASON_SKIP_SWIFT:-}\" ] && exit 0\n\
         [ -n \"${MASON_SKIP_COMPOSE:-}\" ] && exit 0\ncargo test -p x\n",
        "swift test\ngradle test\n",
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
}

#[test]
fn large_script_without_guard_is_refused() {
    let out = guard("swift test\ngradle test\n", "");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(
        err.contains("runs swift without testing MASON_SKIP_SWIFT"),
        "{err}"
    );
    assert!(
        err.contains("runs gradle without testing MASON_SKIP_COMPOSE"),
        "{err}"
    );
}
