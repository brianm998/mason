// SPDX-License-Identifier: GPL-3.0-or-later

//! Was `scripts/exit/s475.sh`: the daemon's tests build into a few executables (`it` plus the
//! separate ones, decision 2182) and the merge that made them lost none.

use std::path::Path;
use std::process::Command;

#[test]
fn the_daemon_has_few_test_executables_and_has_kept_its_tests() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let top = std::fs::read_dir(dir.join("tests"))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "rs")
        })
        .count();
    // The library, the binary and `it` are three more.
    assert!(
        top + 3 <= 24,
        "{top} top-level test files: the tests are not merged"
    );
    // 931 was the whole package's count at the merge; `it` alone must hold that many.
    let out = Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .output()
        .unwrap();
    assert!(out.status.success());
    let tests = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.ends_with(": test"))
        .count();
    assert!(tests >= 931, "tests were dropped: {tests}");
    // The tests only macOS compiles, which a count on Linux cannot see.
    for (file, name) in [
        ("src/taskcache.rs", "fn the_real_clone_keeps_mtimes"),
        (
            "src/jobs.rs",
            "fn with_pty_the_command_runs_under_script_with_its_own_exit_code",
        ),
        (
            "src/jobs.rs",
            "fn a_stopped_pty_run_leaves_no_command_behind",
        ),
        (
            "src/update.rs",
            "fn installed_binaries_are_adhoc_signed_with_a_mason_identifier",
        ),
    ] {
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        assert!(text.contains(name), "{file} lacks {name}");
    }
}

/// Was checked by `scripts/exit/s1287.sh`, `s1343.sh` and `s1752.sh`, which otherwise only ran
/// cargo tests.
#[test]
fn the_decision_records_stay_and_the_triage_guard_is_protected() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "docs/decisions/1277-agent-cli-hold.md",
        "docs/decisions/1333-triage-answers-first.md",
        "docs/decisions/1742-extension-notices.md",
    ] {
        assert!(root.join(file).exists(), "{file} is gone");
    }
    let protect = std::fs::read_to_string(root.join("crates/daemon/src/protect.rs")).unwrap();
    assert!(protect.contains("crates/daemon/src/triageguard.rs"));
}
