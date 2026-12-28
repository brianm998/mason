// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Decision 2751: both exit-script runners answer a marked cargo-only script, and the `cargo` shim
//! answers a single `cargo test` call, from the libtest lines of a cargo-workspace run on this
//! tree (`MASON_CARGO_RUN_LOG`). A fake `cargo` appends one line to a counter file per call, so a
//! call that was answered and not run leaves the counter empty.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn scripts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts")
}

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
            format!("#!/usr/bin/env bash\n# mason: cargo-only\nset -euo pipefail\n{body}\n"),
        )
        .unwrap();
    }
    fs::create_dir_all(d.join("fakebin")).unwrap();
    let cargo = d.join("fakebin/cargo");
    fs::write(
        &cargo,
        format!(
            "#!/bin/sh\necho \"$*\" >> \"{c}\"\necho 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'\n",
            c = d.join("counter").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(d.join("counter"), "").unwrap();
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
    fn log(&self, body: &str) -> PathBuf {
        let p = self.root.join("run.log");
        fs::write(&p, body).unwrap();
        p
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.root.join("counter"))
            .unwrap()
            .lines()
            .count()
    }

    fn reset(&self) {
        fs::write(self.root.join("counter"), "").unwrap();
    }

    fn run_all(&self, log: Option<&Path>) -> String {
        let mut c = Command::new("bash");
        c.arg(self.root.join("scripts/run-exit-scripts.sh"))
            .current_dir(&self.root)
            .env("PATH", &self.path)
            .env("MASON_EXIT_FALLBACK", "1")
            .env_remove("MASON_CARGO_RUN_LOG");
        if let Some(l) = log {
            c.env("MASON_CARGO_RUN_LOG", l);
        }
        let o = c.output().unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    }

    fn run_changed(&self, log: Option<&Path>) -> String {
        let only = fs::read_dir(self.root.join("scripts/exit"))
            .unwrap()
            .map(|e| format!("scripts/exit/{}", e.unwrap().file_name().to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        let mut c = Command::new("bash");
        c.arg(self.root.join("scripts/run-changed-exit-scripts.sh"))
            .current_dir(&self.root)
            .env("PATH", &self.path)
            .env("MASON_EXIT_ONLY", only)
            .env_remove("MASON_EXIT_SHARD")
            .env_remove("MASON_CARGO_RUN_LOG");
        if let Some(l) = log {
            c.env("MASON_CARGO_RUN_LOG", l);
        }
        String::from_utf8_lossy(&c.output().unwrap().stdout).into()
    }
}

const BOTH: &str = "test x::alpha ... ok\ntest x::beta ... ok\n";
const LINE: &str = "cargo test -q -p x alpha beta";

#[test]
fn a_covered_marked_script_is_answered_and_not_run_in_both_runners() {
    let f = fixture(&[("s101", LINE)]);
    let log = f.log(BOTH);
    let out = f.run_changed(Some(&log));
    assert!(out.contains("PASS s101 (from cargo-workspace)"), "{out}");
    assert!(out.contains("1 script(s) answered"), "{out}");
    let out = f.run_all(Some(&log));
    assert!(out.contains("PASS s101 (from cargo-workspace)"), "{out}");
    assert_eq!(f.calls(), 0);
}

fn runs_whole(body: &str, log: Option<&str>) {
    let f = fixture(&[("s101", body)]);
    let path = log.map(|l| f.log(l));
    let out = f.run_changed(path.as_deref());
    assert!(
        out.contains("PASS s101") && !out.contains("from cargo-workspace"),
        "{out}"
    );
    assert!(f.calls() >= 1, "changed runner: {out}");
    f.reset();
    let out = f.run_all(path.as_deref());
    assert!(!out.contains("from cargo-workspace)"), "{out}");
    assert!(f.calls() >= 1, "plain runner: {out}");
}

#[test]
fn a_filter_missing_from_the_log_runs_the_script() {
    runs_whole(LINE, Some("test x::alpha ... ok\n"));
}

#[test]
fn a_failed_match_runs_the_script() {
    runs_whole(
        LINE,
        Some("test x::alpha ... ok\ntest x::beta ... ok\ntest x::beta_two ... FAILED\n"),
    );
}

#[test]
fn an_ignored_match_runs_the_script() {
    runs_whole(
        LINE,
        Some("test x::alpha ... ok\ntest x::beta ... ok\ntest x::beta_slow ... ignored\n"),
    );
}

#[test]
fn an_empty_or_absent_log_runs_the_script() {
    runs_whole(LINE, Some(""));
    runs_whole(LINE, None);
}

#[test]
fn a_line_with_no_filter_is_never_covered() {
    runs_whole("cargo test -q -p x", Some(BOTH));
}

#[test]
fn a_filter_that_matches_nothing_is_not_credited() {
    // Only a name that failed matches: no `ok` name does.
    runs_whole(LINE, Some("test x::gamma ... ok\n"));
}

#[test]
fn a_mixed_script_has_its_covered_line_answered_by_the_shim() {
    let f = fixture(&[(
        "s102",
        "cargo test -q -p x alpha | grep '^test result: ok. 1 passed'\n\
         cargo test -q -p x other\n\
         echo hi | grep -q hi\n\
         echo ran >> \"$PWD/ran.txt\"",
    )]);
    // The marker makes the script invalid as cargo-only (a pipe), so it runs whole.
    let log = f.log("test x::alpha ... ok\n");
    let out = f.run_changed(Some(&log));
    assert!(out.contains("PASS s102") && !out.contains("(from"), "{out}");
    assert!(out.contains("1 cargo line(s) answered"), "{out}");
    assert_eq!(f.calls(), 1, "only the uncovered line reaches cargo");
    assert!(f.root.join("ran.txt").exists());
}
