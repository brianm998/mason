// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #2882 (F2): the cargo test lines of mixed exit scripts live in `docs/exit-scripts/cargo-manifest.txt`
//! and `scripts/cargo-only.sh manifest` checks each row of a selected script against the cargo run's
//! log: a row needs a passing `test NAME ... ok` line, never a pass for "nothing matched".

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    calls: PathBuf,
}

/// A scratch repository with `cargo-only.sh`, the given manifest, and a fake `cargo` that records
/// each call and reports one passing test.
fn fx(manifest: &str) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_path_buf();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&d)
        .status()
        .unwrap()
        .success());
    fs::create_dir_all(d.join("scripts/exit")).unwrap();
    fs::create_dir_all(d.join("docs/exit-scripts")).unwrap();
    fs::create_dir_all(d.join("fakebin")).unwrap();
    for f in [
        "cargo-only.sh",
        "run-exit-scripts.sh",
        "run-changed-exit-scripts.sh",
    ] {
        fs::copy(repo().join("scripts").join(f), d.join("scripts").join(f)).unwrap();
    }
    fs::write(d.join("docs/exit-scripts/cargo-manifest.txt"), manifest).unwrap();
    fs::write(
        d.join("docs/exit-scripts/cargo-manifest-retired.txt"),
        "s9\n",
    )
    .unwrap();
    let calls = d.join("calls.txt");
    let cargo = d.join("fakebin/cargo");
    fs::write(
        &cargo,
        format!(
            "#!/bin/sh\necho \"$*\" >> \"{}\"\necho 'test result: ok. 1 passed; 0 failed'\n",
            calls.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    Fx {
        root: d,
        _dir: dir,
        calls,
    }
}

impl Fx {
    fn script(&self, id: &str) {
        fs::write(
            self.root.join(format!("scripts/exit/{id}.sh")),
            "#!/usr/bin/env bash\n",
        )
        .unwrap();
    }
    fn log(&self, lines: &str) -> PathBuf {
        let p = self.root.join("cargo.log");
        fs::write(&p, lines).unwrap();
        p
    }
    fn cargo_calls(&self) -> usize {
        fs::read_to_string(&self.calls)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }
    /// (exit ok, stdout) of `cargo-only.sh manifest ARGS`.
    fn manifest(&self, log: Option<&Path>, args: &[&str]) -> (bool, String) {
        let mut c = Command::new("bash");
        c.arg(self.root.join("scripts/cargo-only.sh"))
            .arg("manifest")
            .args(args)
            .current_dir(&self.root)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.root.join("fakebin").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env_remove("MASON_CARGO_RUN_LOG")
            .env_remove("MASON_CARGO_ONLY_RUN_LOG");
        if let Some(l) = log {
            c.env("MASON_CARGO_ONLY_RUN_LOG", l);
        }
        let o = c.output().unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into(),
        )
    }
}

const MANIFEST: &str = "# header\n\
    s1 mason-daemon --lib alpha_test beta::\n\
    s1 mason-core,mason-store --test it gamma\n\
    s2 mason-daemon --lib delta\n";

#[test]
fn a_log_with_every_filter_passes_the_script_with_no_cargo_call() {
    let f = fx(MANIFEST);
    f.script("s1");
    let log = f.log(
        "test x::alpha_test ... ok\ntest beta::one ... ok\ntest it::gamma_one ... ok <0.1s>\n",
    );
    let (ok, out) = f.manifest(Some(&log), &["scripts/exit/s1.sh"]);
    assert!(ok, "{out}");
    assert!(out.contains("test cargo-manifest/s1 ... ok"), "{out}");
    assert_eq!(f.cargo_calls(), 0);
}

#[test]
fn a_row_whose_filter_matches_no_passing_test_fails() {
    let f = fx(MANIFEST);
    f.script("s1");
    let log = f.log("test x::alpha_test ... ok\ntest beta::one ... ok\n");
    let (ok, out) = f.manifest(Some(&log), &["s1"]);
    assert!(!ok, "{out}");
    assert!(
        out.contains("MASON-CARGO-ONLY s1 FAILED (manifest row s1 mason-core,mason-store --test it gamma matched no passing test)"),
        "{out}"
    );
    assert!(!out.contains("cargo-manifest/s1 ... ok"), "{out}");
    assert_eq!(f.cargo_calls(), 0);
}

#[test]
fn a_narrowed_run_runs_the_row_its_log_lacks_through_cargo() {
    let f = fx(MANIFEST);
    f.script("s1");
    let log = f.log("test x::alpha_test ... ok\ntest beta::one ... ok\n");
    let (_ok, out) = f.manifest(Some(&log), &["--narrowed", "s1"]);
    assert_eq!(f.cargo_calls(), 1, "only the uncovered row runs: {out}");
    let calls = fs::read_to_string(&f.calls).unwrap();
    assert!(calls.contains("-- gamma"), "{calls}");
}

#[test]
fn a_matching_failed_test_fails_the_row() {
    let f = fx(MANIFEST);
    f.script("s2");
    let log = f.log("test a::delta_one ... ok\ntest a::delta_two ... FAILED\n");
    let (ok, out) = f.manifest(Some(&log), &["s2"]);
    assert!(!ok, "{out}");
    assert!(out.contains("MASON-CARGO-ONLY s2 FAILED"), "{out}");
}

#[test]
fn a_matching_ignored_test_fails_the_row() {
    let f = fx(MANIFEST);
    f.script("s2");
    let log = f.log("test a::delta_one ... ok\ntest a::delta_two ... ignored, slow\n");
    let (ok, out) = f.manifest(Some(&log), &["s2"]);
    assert!(!ok, "{out}");
    assert!(out.contains("MASON-CARGO-ONLY s2 FAILED"), "{out}");
}

#[test]
fn a_row_of_a_script_that_is_not_selected_is_not_checked() {
    let f = fx(MANIFEST);
    let log = f.log("test a::delta_one ... ok\n");
    // s1's rows match nothing in the log, but only s2 is selected.
    let (ok, out) = f.manifest(Some(&log), &["scripts/exit/s2.sh"]);
    assert!(ok, "{out}");
    assert!(
        out.contains("cargo-manifest/s2 ... ok") && !out.contains("s1"),
        "{out}"
    );
}

#[test]
fn retired_rows_are_checked_only_with_the_flag_and_a_log() {
    let f = fx("s9 mason-daemon --lib gone_test\n");
    let log = f.log("test a::other ... ok\n");
    let (ok, out) = f.manifest(Some(&log), &[]);
    assert!(ok && out.is_empty() && f.cargo_calls() == 0, "{out}");
    // A retired row the (narrowed) log lacks is run through cargo, not called red.
    let (ok, out) = f.manifest(Some(&log), &["--retired"]);
    assert!(ok && out.contains("cargo-manifest/s9 ... ok"), "{out}");
    assert_eq!(f.cargo_calls(), 1);
    // One the log has is answered from it, with no cargo call.
    let log = f.log("test a::gone_test ... ok\n");
    let (ok, out) = f.manifest(Some(&log), &["--retired"]);
    assert!(ok && out.contains("cargo-manifest/s9 ... ok"), "{out}");
    assert_eq!(f.cargo_calls(), 1);
    // A script that exists again is that script's row: red when the log lacks it.
    f.script("s9");
    let log = f.log("test a::other ... ok\n");
    let (ok, out) = f.manifest(Some(&log), &["s9"]);
    assert!(!ok && out.contains("MASON-CARGO-ONLY s9 FAILED"), "{out}");
}

#[test]
fn with_no_log_each_uncovered_row_runs_once_through_cargo() {
    let f = fx(MANIFEST);
    let (ok, out) = f.manifest(None, &["s1"]);
    assert!(ok, "{out}");
    assert_eq!(f.cargo_calls(), 2, "one call per row of s1");
    let calls = fs::read_to_string(&f.calls).unwrap();
    assert!(
        calls.contains("test -p mason-daemon --lib -- alpha_test beta::"),
        "{calls}"
    );
    assert!(
        calls.contains("test -p mason-core -p mason-store --test it -- gamma"),
        "{calls}"
    );
}

const OTHER_LINE: &str = "#!/usr/bin/env bash\nset -euo pipefail\necho other work\n";

#[test]
fn both_runners_fail_a_script_whose_row_matches_nothing_and_pass_one_that_matches() {
    let f = fx("s55 mason-daemon --lib needed_test\n");
    fs::write(f.root.join("scripts/exit/s55.sh"), OTHER_LINE).unwrap();
    let run = |log: &Path| {
        let all = Command::new("bash")
            .arg(f.root.join("scripts/run-exit-scripts.sh"))
            .current_dir(&f.root)
            .env("MASON_CARGO_RUN_LOG", log)
            .env("MASON_EXIT_FALLBACK", "1")
            .output()
            .unwrap();
        let changed = Command::new("bash")
            .arg(f.root.join("scripts/run-changed-exit-scripts.sh"))
            .current_dir(&f.root)
            .env("MASON_CARGO_RUN_LOG", log)
            .env("MASON_EXIT_ONLY", "scripts/exit/s55.sh")
            .env_remove("MASON_EXIT_SHARD")
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    f.root.join("fakebin").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env_remove("MASON_REAL_CARGO")
            .output()
            .unwrap();
        (
            all.status.success(),
            String::from_utf8_lossy(&all.stderr).into_owned(),
            changed.status.success(),
            String::from_utf8_lossy(&changed.stdout).into_owned(),
        )
    };
    let miss = f.log("test a::something_else ... ok\n");
    let (a_ok, a_err, c_ok, c_out) = run(&miss);
    assert!(
        !a_ok && a_err.contains("FAILED: scripts/exit/s55.sh"),
        "{a_err}"
    );
    assert!(!c_ok && c_out.contains("FAIL s55"), "{c_out}");
    // The changed-scripts runner runs the row its log lacks; the fake cargo names no such test.
    assert!(
        c_out.contains("manifest row s55 mason-daemon --lib needed_test matched no passing test"),
        "{c_out}"
    );
    assert!(f.cargo_calls() > 0, "{c_out}");
    let hit = f.log("test a::needed_test ... ok\n");
    let (a_ok, a_err, c_ok, c_out) = run(&hit);
    assert!(a_ok, "{a_err}");
    assert!(c_ok && c_out.contains("PASS s55"), "{c_out}");
}

/// #4309: the cargo run beside the exit scripts may be narrowed to the change, so a row its log
/// lacks runs through cargo. It stays red when the run fails, names no test for a filter, or has a
/// matching test ignored.
#[test]
fn the_changed_runner_runs_a_row_its_log_lacks_and_judges_that_run() {
    let f = fx("s55 mason-daemon --lib needed_test other_test\n");
    fs::write(f.root.join("scripts/exit/s55.sh"), OTHER_LINE).unwrap();
    let log = f.log("test a::something_else ... ok\n");
    let run = |lines: &str, rc: u8| {
        fs::write(
            f.root.join("fakebin/cargo"),
            format!("#!/bin/sh\ncat <<'EOT'\n{lines}\nEOT\nexit {rc}\n"),
        )
        .unwrap();
        let o = Command::new("bash")
            .arg(f.root.join("scripts/run-changed-exit-scripts.sh"))
            .current_dir(&f.root)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    f.root.join("fakebin").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env("MASON_CARGO_RUN_LOG", &log)
            .env("MASON_EXIT_ONLY", "scripts/exit/s55.sh")
            .env_remove("MASON_REAL_CARGO")
            .env_remove("MASON_EXIT_SHARD")
            .output()
            .unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
        )
    };
    let both = "test a::needed_test ... ok\ntest a::other_test ... ok\n\
        test result: ok. 2 passed; 0 failed";
    let (ok, out) = run(both, 0);
    assert!(ok && out.contains("PASS s55"), "{out}");
    let (ok, out) = run(both, 101);
    assert!(!ok && out.contains("FAIL s55"), "{out}");
    let (ok, out) = run(
        "test a::needed_test ... ok\ntest result: ok. 1 passed; 0 failed",
        0,
    );
    assert!(!ok && out.contains("FAIL s55"), "{out}");
    let ignored = format!("test a::other_test_slow ... ignored\n{both}");
    let (ok, out) = run(&ignored, 0);
    assert!(!ok && out.contains("FAIL s55"), "{out}");
}

#[test]
fn a_marked_script_with_manifest_rows_is_not_answered_from_the_cargo_run_alone() {
    let f = fx("s6 mason-daemon --lib needed_test\n");
    let body =
        "# mason: cargo-only\nset -euo pipefail\ncargo test -p mason-daemon --lib other_test\n";
    fs::write(f.root.join("scripts/exit/s6.sh"), body).unwrap();
    fs::write(f.root.join("scripts/exit/s7.sh"), body).unwrap();
    let log = f.log("test a::needed_test ... ok\ntest a::other_test ... ok\n");
    let cargo_only = |args: &[&str]| {
        Command::new("bash")
            .arg(f.root.join("scripts/cargo-only.sh"))
            .args(args)
            .current_dir(&f.root)
            .env("MASON_CARGO_RUN_LOG", &log)
            .status()
            .unwrap()
            .success()
    };
    assert!(!cargo_only(&["covers", "scripts/exit/s6.sh"]));
    assert!(!cargo_only(&["valid", "scripts/exit/s6.sh"]));
    assert!(cargo_only(&["covers", "scripts/exit/s7.sh"]));
    assert!(cargo_only(&["valid", "scripts/exit/s7.sh"]));
}

#[test]
fn a_manifest_named_by_the_environment_that_is_not_there_is_an_error_not_a_pass() {
    let f = fx(MANIFEST);
    let o = Command::new("bash")
        .arg(f.root.join("scripts/cargo-only.sh"))
        .args(["manifest", "s1"])
        .current_dir(&f.root)
        .env("MASON_CARGO_MANIFEST", f.root.join("nowhere.txt"))
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("MASON-CARGO-ONLY manifest FAILED"));
}

/// The words of a cargo test line as (packages, target, filters), `-q` dropped; bare words before
/// `--` count as filters, so a line the manifest could not take is compared as well.
fn parts(words: &[&str]) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut p, mut t, mut f) = (vec![], vec![], vec![]);
    let mut i = 0;
    let mut after = false;
    while i < words.len() {
        let w = words[i];
        if after {
            f.push(w.to_string());
        } else {
            match w {
                "--" => after = true,
                "-q" | "--quiet" => {}
                "-p" | "--package" => {
                    i += 1;
                    p.push(words[i].to_string());
                }
                "--test" | "--bin" => {
                    t.push(w.to_string());
                    i += 1;
                    t.push(words[i].to_string());
                }
                _ if w.starts_with('-') => t.push(w.to_string()),
                _ => f.push(w.to_string()),
            }
        }
        i += 1;
    }
    (p, t, f)
}

fn packages() -> Vec<String> {
    let mut names = vec![];
    for e in fs::read_dir(repo().join("crates")).unwrap() {
        let toml = e.unwrap().path().join("Cargo.toml");
        if let Ok(s) = fs::read_to_string(toml) {
            if let Some(n) = s.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("name = \"")
                    .and_then(|r| r.strip_suffix('"'))
            }) {
                names.push(n.to_string());
            }
        }
    }
    names
}

#[test]
fn every_row_names_a_script_or_a_retired_one_a_package_and_no_script_still_holds_it() {
    let manifest = fs::read_to_string(repo().join("docs/exit-scripts/cargo-manifest.txt")).unwrap();
    let retired: Vec<String> =
        fs::read_to_string(repo().join("docs/exit-scripts/cargo-manifest-retired.txt"))
            .unwrap()
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(String::from)
            .collect();
    let pkgs = packages();
    let mut rows = vec![];
    for l in manifest
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let w: Vec<&str> = l.split_whitespace().collect();
        assert!(w.len() >= 4, "a row needs id, package, target, filter: {l}");
        let exists = repo().join(format!("scripts/exit/{}.sh", w[0])).exists();
        assert!(
            exists || retired.iter().any(|r| r == w[0]),
            "row of a script that is neither there nor retired: {l}"
        );
        for p in w[1].split(',') {
            assert!(pkgs.iter().any(|k| k == p), "no package {p} in {l}");
        }
        let target: Vec<String> = if w[2] == "-" {
            vec![]
        } else {
            let mut t = vec![w[2].to_string()];
            let mut k = 3;
            if matches!(w[2], "--test" | "--bin") {
                t.push(w[3].to_string());
                k = 4;
            }
            assert!(w.len() > k, "a row needs a filter: {l}");
            rows.push((
                w[0].to_string(),
                (
                    w[1].split(',').map(String::from).collect::<Vec<_>>(),
                    t,
                    w[k..].iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                ),
            ));
            continue;
        };
        rows.push((
            w[0].to_string(),
            (
                w[1].split(',').map(String::from).collect(),
                target,
                w[3..].iter().map(|s| s.to_string()).collect(),
            ),
        ));
    }
    assert!(rows.len() > 100, "the manifest holds the moved lines");
    for (id, row) in &rows {
        let path = repo().join(format!("scripts/exit/{id}.sh"));
        let Ok(body) = fs::read_to_string(&path) else {
            continue;
        };
        for line in body.lines() {
            if let Some(rest) = line.strip_prefix("cargo test") {
                let w: Vec<&str> = rest.split_whitespace().collect();
                assert_ne!(&parts(&w), row, "{id} still holds the line of its row");
            }
        }
    }
}

#[test]
fn s117_and_s244_are_deleted_and_retired() {
    for id in ["s117", "s244"] {
        assert!(!repo().join(format!("scripts/exit/{id}.sh")).exists());
    }
    let retired =
        fs::read_to_string(repo().join("docs/exit-scripts/cargo-manifest-retired.txt")).unwrap();
    assert!(retired.lines().any(|l| l == "s117") && retired.lines().any(|l| l == "s244"));
    let m = fs::read_to_string(repo().join("docs/exit-scripts/cargo-manifest.txt")).unwrap();
    assert!(
        m.contains("s244 mason-daemon --lib a_slot_held_outside_the_broker_is_not_granted_again")
    );
}

/// #4254: a narrowed cargo run that lacks a row's tests makes its script red, so the tests the
/// s1646 lib row names are in the regression set, which a narrowed run of a C0 change includes.
#[test]
fn the_s1646_lib_row_is_answered_by_the_regression_set() {
    let read = |p: &str| fs::read_to_string(repo().join(p)).unwrap();
    let regression = read(".mason/regression-tests.txt");
    let named: Vec<&str> = regression
        .lines()
        .filter_map(|l| l.strip_prefix("-p mason-daemon --lib -- "))
        .flat_map(str::split_whitespace)
        .collect();
    let manifest = read("docs/exit-scripts/cargo-manifest.txt");
    let filters = manifest
        .lines()
        .find_map(|l| l.strip_prefix("s1646 mason-daemon --lib "))
        .expect("s1646 has a lib row");
    for f in filters.split_whitespace() {
        assert!(
            named.iter().any(|n| n.contains(f)),
            "no regression test answers {f}"
        );
    }
}
