// SPDX-License-Identifier: GPL-3.0-or-later

//! #3727: scripts/cargo-only.sh answers from a log far longer than a pipe buffer when the match
//! is near its top, for passing and for failed tests alike.

use std::fs;
use std::path::Path;
use std::process::Command;

/// `answer`'s exit code and output for a long log that starts with `head`.
fn answer(head: &str) -> (i32, String) {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("run.log");
    let filler: String = (0..5000)
        .map(|n| format!("test some::long::module::path::filler_{n} ... ok\n"))
        .collect();
    assert!(filler.len() > 200_000);
    fs::write(&log, format!("{head}{filler}")).unwrap();
    let out = Command::new("bash")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/cargo-only.sh"))
        .args(["answer", "wanted_name"])
        .env("MASON_CARGO_RUN_LOG", &log)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn a_match_early_in_a_long_log_is_covered() {
    let (code, out) = answer("test a::wanted_name ... ok\n");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("test a::wanted_name ... ok"), "{out}");
    assert!(out.contains("test result: ok. 1 passed"), "{out}");
}

#[test]
fn a_failed_or_ignored_match_early_in_a_long_log_is_not_covered() {
    // The bad names go first in their own list, which is as long as the passing one.
    for bad in ["FAILED", "ignored"] {
        let rest: String = (0..5000)
            .map(|n| format!("test some::long::module::path::broken_{n} ... {bad}\n"))
            .collect();
        let (code, out) = answer(&format!(
            "test a::wanted_name ... ok\ntest b::wanted_name ... {bad}\n{rest}"
        ));
        assert_eq!(code, 1, "{bad}: {out}");
    }
}
