// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: runs the bash regression script with a stub `cargo`.

//! `scripts/run-regression-tests.sh` builds every target once and runs each group by executing the
//! built test binary (decisions 2989, 3035): lines are grouped by selector, one
//! `--no-run --message-format=json` call builds everything first, no other cargo call builds, each
//! group's output streams as it is produced, and the output keeps the shape the suite's regex
//! parser reads.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/run-regression-tests.sh")
}

struct Run {
    out: String,
    code: i32,
    /// Every cargo call's arguments.
    calls: Vec<String>,
    /// Every test binary run: `<exe name> <args>`.
    exes: Vec<String>,
}

/// A temp dir holding `lines` as the regression file and a stub `cargo`. On `--no-run` the stub
/// prints one JSON `compiler-artifact` per `-p` package and target asked for, each naming a stub
/// test binary that logs its arguments and prints `ok` for each name, unless `mode` says otherwise.
fn setup(lines: &str, mode: &str) -> (tempfile::TempDir, Command) {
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
case " $* " in *" --no-run "*) ;; *) echo "UNEXPECTED cargo build/run: $*" >> "$STUB_LOG"; exit 99 ;; esac
echo "   Compiling stub" >&2
pkgs=(); tgts=(); prev=""
for a in "$@"; do
  [ "$prev" = "-p" ] && pkgs+=("$a")
  [ "$prev" = "--test" ] && tgts+=("test:$a")
  [ "$a" = "--lib" ] && tgts+=("lib:lib")
  [ "$a" = "--bins" ] && tgts+=("bin:bin")
  prev="$a"
done
for p in "${pkgs[@]}"; do
  mkdir -p "$STUB_DIR/pkgs/$p"
  printf '[package]\nname = "%s"\n' "$p" > "$STUB_DIR/pkgs/$p/Cargo.toml"
  for t in "${tgts[@]}"; do
    kind="${t%%:*}"; name="${t#*:}"
    exe="$STUB_DIR/exes/${p}_${kind}_${name}"
    mkdir -p "$STUB_DIR/exes"
    cp "$STUB_DIR/exe.sh" "$exe"
    printf '{"reason":"compiler-artifact","package_id":"path+file:///x#%s@0.1.0","manifest_path":"%s","target":{"kind":["%s"],"name":"%s"},"profile":{"test":true},"executable":"%s"}\n' "$p" "$STUB_DIR/pkgs/$p/Cargo.toml" "$kind" "$name" "$exe"
  done
done
exit 0
"#,
    )
    .unwrap();
    std::fs::write(
        d.join("exe.sh"),
        r#"#!/bin/bash
echo "$(basename "$0") $*" >> "$STUB_LOG"
case "$STUB_MODE" in
  silent_fail) exit 101 ;;
  failed_test) echo "test x::bad ... FAILED"; echo "test result: FAILED"; exit 101 ;;
  stream)
    echo "test first::one ... ok"
    n=0
    while [ ! -e "$STUB_DIR/release" ] && [ "$n" -lt 300 ]; do sleep 0.1; n=$((n+1)); done
    [ -e "$STUB_DIR/release" ] || { echo gave-up > "$STUB_DIR/gave-up"; exit 1; }
    echo "test result: ok"; exit 0 ;;
esac
for a in "$@"; do [ "$a" = "--exact" ] || echo "test $a ... ok"; done
echo "test result: ok"
exit 0
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    for f in [&stub, &d.join("exe.sh")] {
        std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut c = Command::new("bash");
    c.arg(script())
        .args(["cargo", "test"])
        .current_dir(d)
        .env("PATH", path)
        .env("STUB_LOG", d.join("calls.log"))
        .env("STUB_DIR", d)
        .env("STUB_MODE", mode);
    (tmp, c)
}

fn run(lines: &str, mode: &str) -> Run {
    let (tmp, mut c) = setup(lines, mode);
    let o = c.output().unwrap();
    let log = std::fs::read_to_string(tmp.path().join("calls.log")).unwrap_or_default();
    let (mut calls, mut exes) = (Vec::new(), Vec::new());
    for l in log.lines() {
        if l.contains("--no-run") || l.starts_with("UNEXPECTED") || l.starts_with("test ") {
            calls.push(l.to_string());
        } else {
            exes.push(l.to_string());
        }
    }
    Run {
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        code: o.status.code().unwrap_or(-1),
        calls,
        exes,
    }
}

#[test]
fn the_prebuild_is_the_only_cargo_build_and_each_group_runs_the_built_binary() {
    let r = run(
        "-p mason-daemon --test it -- a::x\n-p mason-daemon --test it -- b::y --exact\n\
         -p mason-daemon --test it -- c::z # c\n-p mason-daemon --test it -- d::w\n\
         -p other --lib -- e::v\n-p third --bins --\n",
        "",
    );
    assert_eq!(r.code, 0, "{}", r.out);
    assert_eq!(r.calls.len(), 1, "{:?}", r.calls);
    assert!(r.calls[0].contains("--no-run") && r.calls[0].contains("--message-format=json"));
    assert_eq!(r.exes.len(), 3, "each group runs once: {:?}", r.exes);
    let it = r
        .exes
        .iter()
        .find(|c| c.starts_with("mason-daemon_test_it"))
        .unwrap();
    for t in ["a::x", "b::y", "c::z", "d::w", "--exact"] {
        assert!(it.contains(t), "{it}");
    }
    for t in ["a::x", "b::y", "c::z", "d::w", "e::v"] {
        assert!(r.out.contains(&format!("test {t} ... ok")), "{}", r.out);
    }
    // A line with no names runs its whole target: no arguments.
    assert!(
        r.exes.iter().any(|c| c.trim_end() == "third_bin_bin"),
        "{:?}",
        r.exes
    );
}

#[test]
fn each_group_prints_its_results_as_they_come() {
    let (tmp, mut c) = setup("-p a --lib -- first::one\n", "stream");
    let mut child = c
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut rd = BufReader::new(child.stdout.take().unwrap());
    let mut seen = String::new();
    loop {
        let mut l = String::new();
        if rd.read_line(&mut l).unwrap() == 0 {
            break;
        }
        seen.push_str(&l);
        if l.starts_with("test first::one ... ok") {
            // The stub test is still waiting for this file: the line came before it exited.
            std::fs::write(tmp.path().join("release"), "").unwrap();
        }
    }
    child.wait().unwrap();
    assert!(
        !tmp.path().join("gave-up").exists(),
        "the line was held until the group ended: {seen}"
    );
    assert!(seen.contains("test result: ok"), "{seen}");
}

#[test]
fn all_targets_are_built_in_one_no_run_call_before_any_test_runs() {
    let r = run(
        "-p a --test t1 -- x\n-p b --lib -- y\n-p a --test t1 -- z\n-p c --bins -- w\n",
        "",
    );
    assert_eq!(r.code, 0, "{}", r.out);
    let first = &r.calls[0];
    assert!(first.contains("--no-run"), "{:?}", r.calls);
    for t in ["-p a", "-p b", "-p c", "--test t1", "--lib", "--bins"] {
        assert!(first.contains(t), "{first}");
    }
    assert_eq!(r.calls.len(), 1, "{:?}", r.calls);
}

#[test]
fn a_line_with_no_names_runs_its_whole_target() {
    let r = run("-p p --test t --\n-p p --test t -- named::one\n", "");
    assert_eq!(r.exes.len(), 1, "{:?}", r.exes);
    assert_eq!(r.exes[0].trim_end(), "p_test_t", "{:?}", r.exes);
}

#[test]
fn a_failed_group_is_still_named_with_its_line() {
    let r = run(
        "-p a --lib -- x\n-p b --lib -- y\n-p b --lib -- z\n",
        "silent_fail",
    );
    assert_eq!(r.code, 1, "{}", r.out);
    assert!(
        r.out.contains("test regression_line_1 ... FAILED"),
        "{}",
        r.out
    );
    assert!(
        r.out.contains("test regression_line_2 ... FAILED"),
        "{}",
        r.out
    );
    assert!(!r.out.contains("regression_line_3"), "{}", r.out);
}

#[test]
fn a_failed_test_line_passes_through_and_the_script_exits_1() {
    let r = run("-p a --lib -- x\n", "failed_test");
    assert_eq!(r.code, 1);
    assert!(r.out.contains("test x::bad ... FAILED"), "{}", r.out);
    assert!(!r.out.contains("regression_line_"), "{}", r.out);
}
