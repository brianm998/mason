// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: runs the bash regression script with a stub `cargo`.

//! `scripts/run-regression-tests.sh` runs each cargo target once (decision 2989): lines are
//! grouped by selector, one `--no-run` call builds everything first, and the output keeps the
//! shape the suite's regex parser reads.

use std::path::{Path, PathBuf};
use std::process::Command;

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/run-regression-tests.sh")
}

struct Run {
    out: String,
    code: i32,
    calls: Vec<String>,
}

/// Runs the script in a temp dir holding `lines` as the regression file. The stub `cargo` logs
/// its arguments; on a test run it prints `ok` for each name, unless `mode` says otherwise.
fn run(lines: &str, mode: &str) -> Run {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    std::fs::create_dir_all(d.join(".mason")).unwrap();
    std::fs::write(d.join(".mason/regression-tests.txt"), lines).unwrap();
    let bin = d.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("cargo");
    std::fs::write(
        &stub,
        r#"#!/bin/bash
echo "$*" >> "$STUB_LOG"
case " $* " in *" --no-run "*) exit 0 ;; esac
case "$STUB_MODE" in
  silent_fail) exit 101 ;;
  failed_test) echo "test x::bad ... FAILED"; echo "test result: FAILED"; exit 101 ;;
esac
seen=0
for a in "$@"; do
  if [ "$seen" = 1 ]; then [ "$a" = "--exact" ] || echo "test $a ... ok"; fi
  [ "$a" = "--" ] && seen=1
done
echo "test result: ok"
exit 0
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = d.join("calls.log");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let o = Command::new("bash")
        .arg(script())
        .args(["cargo", "test"])
        .current_dir(d)
        .env("PATH", path)
        .env("STUB_LOG", &log)
        .env("STUB_MODE", mode)
        .output()
        .unwrap();
    let calls = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    Run {
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        code: o.status.code().unwrap_or(-1),
        calls,
    }
}

#[test]
fn lines_naming_the_same_target_run_in_one_cargo_call() {
    let r = run(
        "-p mason-daemon --test it -- a::x\n-p mason-daemon --test it -- b::y\n\
         -p mason-daemon --test it -- c::z # c\n-p mason-daemon --test it -- d::w\n\
         -p other --lib -- e::v\n",
        "",
    );
    assert_eq!(r.code, 0, "{}", r.out);
    let runs: Vec<&String> = r.calls.iter().filter(|c| !c.contains("--no-run")).collect();
    assert_eq!(runs.len(), 2, "{:?}", r.calls);
    let it = runs.iter().find(|c| c.contains("--test it")).unwrap();
    for t in ["a::x", "b::y", "c::z", "d::w"] {
        assert!(it.contains(t), "{it}");
        assert!(r.out.contains(&format!("test {t} ... ok")), "{}", r.out);
    }
}

#[test]
fn all_targets_are_built_in_one_no_run_call_before_any_test_runs() {
    let r = run(
        "-p a --test t1 -- x\n-p b --lib -- y\n-p a --test t1 -- z\n-p c --bins -- w\n",
        "",
    );
    let first = &r.calls[0];
    assert!(first.contains("--no-run"), "{:?}", r.calls);
    for t in ["-p a", "-p b", "-p c", "--test t1", "--lib", "--bins"] {
        assert!(first.contains(t), "{first}");
    }
    assert_eq!(r.calls.iter().filter(|c| c.contains("--no-run")).count(), 1);
}

#[test]
fn a_line_with_no_names_runs_its_whole_target() {
    let r = run("-p p --test t --\n-p p --test t -- named::one\n", "");
    let runs: Vec<&String> = r.calls.iter().filter(|c| !c.contains("--no-run")).collect();
    assert_eq!(runs.len(), 1, "{:?}", r.calls);
    assert!(!runs[0].contains("named::one") && !runs[0].contains(" -- "), "{}", runs[0]);
}

#[test]
fn a_failed_call_without_a_failed_test_reports_its_first_line() {
    let r = run("-p a --lib -- x\n-p b --lib -- y\n-p b --lib -- z\n", "silent_fail");
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(r.out.contains("test regression_line_1 ... FAILED"), "{}", r.out);
    assert!(r.out.contains("test regression_line_2 ... FAILED"), "{}", r.out);
    assert!(!r.out.contains("regression_line_3"), "{}", r.out);
}

#[test]
fn a_failed_test_line_passes_through_and_the_script_exits_1() {
    let r = run("-p a --lib -- x\n", "failed_test");
    assert_eq!(r.code, 1);
    assert!(r.out.contains("test x::bad ... FAILED"), "{}", r.out);
    assert!(!r.out.contains("regression_line_"), "{}", r.out);
}
