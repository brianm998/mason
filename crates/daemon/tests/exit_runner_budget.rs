// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! scripts/run-changed-exit-scripts.sh against a throwaway repository with fake exit scripts:
//! the run's time budget (`MASON_RUN_BUDGET_S`) ends it red with a verdict for every script
//! instead of being killed with none, and passes are kept between runs of the same tree under
//! `MASON_TASK_CACHE`. Outcomes only: no assertion reads the clock. The fakes are shell scripts;
//! no binary is copied.

use nix::sys::signal::{killpg, Signal};
use nix::unistd::Pid;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

fn runner() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/run-changed-exit-scripts.sh")
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .expect("git runs")
        .success();
    assert!(ok, "git {args:?} failed");
}

/// A repository whose last commit adds the fake scripts `(name, body)`; its base is the one before.
struct Repo {
    dir: tempfile::TempDir,
    base: String,
}

impl Repo {
    fn new(scripts: &[(&str, &str)]) -> Repo {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path();
        git(p, &["init", "-q", "."]);
        git(p, &["config", "user.email", "t@example.invalid"]);
        git(p, &["config", "user.name", "t"]);
        git(p, &["config", "commit.gpgsign", "false"]);
        std::fs::write(p.join("README"), "base\n").unwrap();
        git(p, &["add", "-A"]);
        git(p, &["commit", "-q", "-m", "base"]);
        let base = Command::new("git")
            .current_dir(p)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let base = String::from_utf8(base.stdout).unwrap().trim().to_string();
        std::fs::create_dir_all(p.join("scripts/exit")).unwrap();
        for (name, body) in scripts {
            std::fs::write(
                p.join(format!("scripts/exit/{name}.sh")),
                format!("#!/usr/bin/env bash\n{body}\n"),
            )
            .unwrap();
        }
        git(p, &["add", "-A"]);
        git(p, &["commit", "-q", "-m", "scripts"]);
        Repo { dir, base }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Runs the runner with `env` set; returns (stdout, exit code).
    fn run(&self, env: &[(&str, &str)]) -> (String, i32) {
        let mut c = Command::new("bash");
        c.arg(runner()).current_dir(self.path());
        for k in [
            "MASON_RUN_BUDGET_S",
            "MASON_RUN_BUDGET_MARGIN_S",
            "MASON_RUN_BUDGET_FLOOR_S",
            "MASON_TASK_CACHE",
            "MASON_EXIT_CACHE",
            "MASON_EXIT_SHARD",
            "MASON_EXIT_JOBS",
            "MASON_EXIT_SCRIPT_LIMIT_S",
            "MASON_EXIT_REPEAT",
            "MASON_EXIT_TREE_KEY",
            "MASON_EXIT_PASSES",
            "MASON_EXIT_IN_CHECK",
            "MASON_TESTS_ALREADY_RAN",
            "MASON_EXIT_ONLY",
            "MASON_EXIT_SELECTION_FILE",
            "MASON_CARGO_ONLY_PASSED",
            "MASON_CARGO_ONLY_EXTRAS",
            "MASON_CARGO_ONLY_DEFER",
        ] {
            c.env_remove(k);
        }
        c.env("MASON_BASE", &self.base);
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().expect("the runner starts");
        (
            String::from_utf8_lossy(&o.stdout).into_owned(),
            o.status.code().unwrap_or(-1),
        )
    }
}

/// The output without the `MASON-EXIT-TIME` lines the runner has printed for every script that
/// ran since #1277. The timing lines are asserted separately, once per script.
fn verdicts(out: &str) -> String {
    out.lines()
        .filter(|l| !l.starts_with("MASON-EXIT-TIME "))
        .map(|l| format!("{l}\n"))
        .collect()
}

fn lines_with(out: &str, prefix: &str) -> Vec<String> {
    out.lines()
        .filter(|l| l.starts_with(prefix))
        .map(String::from)
        .collect()
}

fn runs_of(mark: &Path, id: &str) -> usize {
    std::fs::read_to_string(mark)
        .unwrap_or_default()
        .lines()
        .filter(|l| *l == id)
        .count()
}

const NOT_RUN: &str = "(not run: out of time; run the check again to continue)";

#[test]
fn a_budget_too_small_for_any_script_reports_each_as_not_run_and_exits_red() {
    let r = Repo::new(&[("s10", "exit 0"), ("s11", "exit 0"), ("s12", "exit 0")]);
    // One second left is under the 60 s floor, whatever the machine's speed.
    let (out, code) = r.run(&[
        ("MASON_RUN_BUDGET_S", "1"),
        ("MASON_RUN_BUDGET_MARGIN_S", "0"),
    ]);
    assert_ne!(code, 0, "{out}");
    for id in ["s10", "s11", "s12"] {
        assert!(
            out.lines().any(|l| l == format!("FAIL {id} {NOT_RUN}")),
            "{out}"
        );
    }
    assert!(lines_with(&out, "PASS").is_empty(), "{out}");
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: 0 passed, 0 failed, 3 not run (time budget 1 s)"),
        "{out}"
    );
}

#[test]
fn the_script_after_the_one_that_used_the_time_is_not_run() {
    // The first script sleeps past what the floor leaves; the budget forces the stop.
    let r = Repo::new(&[("s10", "sleep 5"), ("s11", "exit 0"), ("s12", "exit 0")]);
    let (out, code) = r.run(&[
        ("MASON_RUN_BUDGET_S", "8"),
        ("MASON_RUN_BUDGET_MARGIN_S", "0"),
        ("MASON_RUN_BUDGET_FLOOR_S", "4"),
    ]);
    assert_ne!(code, 0, "{out}");
    assert!(out.lines().any(|l| l == "PASS s10"), "{out}");
    assert!(
        out.lines().any(|l| l == format!("FAIL s11 {NOT_RUN}")),
        "{out}"
    );
    assert!(
        out.lines().any(|l| l == format!("FAIL s12 {NOT_RUN}")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: 1 passed, 0 failed, 2 not run (time budget 8 s)"),
        "{out}"
    );
}

#[test]
fn a_script_is_held_to_the_time_left_and_the_runner_ends_by_itself() {
    let r = Repo::new(&[("s10", "sleep 300"), ("s11", "exit 0")]);
    let (out, code) = r.run(&[
        ("MASON_RUN_BUDGET_S", "4"),
        ("MASON_RUN_BUDGET_MARGIN_S", "0"),
        ("MASON_RUN_BUDGET_FLOOR_S", "2"),
    ]);
    assert_ne!(code, 0, "{out}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("FAIL s10 (not run: out of time; cut at the run's time budget")),
        "{out}"
    );
    assert!(
        out.lines().any(|l| l == format!("FAIL s11 {NOT_RUN}")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: 0 passed, 0 failed, 2 not run (time budget 4 s)"),
        "{out}"
    );
}

#[test]
fn passes_are_kept_for_the_same_tree_and_a_fail_is_not() {
    let r = Repo::new(&[
        ("s10", "echo s10 >> \"$MASON_TEST_MARK\""),
        ("s11", "echo s11 >> \"$MASON_TEST_MARK\""),
        ("s12", "echo s12 >> \"$MASON_TEST_MARK\"; exit 1"),
    ]);
    let cache = tempfile::tempdir().unwrap();
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("mark");
    let env = [
        ("MASON_TASK_CACHE", cache.path().to_str().unwrap()),
        ("MASON_EXIT_CACHE", "1"),
        ("MASON_TEST_MARK", mark.to_str().unwrap()),
    ];
    let (out, code) = r.run(&env);
    assert_ne!(code, 0, "{out}");
    assert!(out.lines().any(|l| l == "PASS s10"), "{out}");
    assert!(out.lines().any(|l| l == "PASS s11"), "{out}");
    assert!(out.lines().any(|l| l == "FAIL s12"), "{out}");

    let (out, code) = r.run(&env);
    assert_ne!(code, 0, "{out}");
    assert!(out.lines().any(|l| l == "PASS s10 (cached)"), "{out}");
    assert!(out.lines().any(|l| l == "PASS s11 (cached)"), "{out}");
    assert!(out.lines().any(|l| l == "FAIL s12"), "{out}");
    assert_eq!(runs_of(&mark, "s10"), 1);
    assert_eq!(runs_of(&mark, "s11"), 1);
    assert_eq!(runs_of(&mark, "s12"), 2, "a fail runs again");
}

#[test]
fn a_change_to_the_tree_or_to_the_script_runs_it_again() {
    let r = Repo::new(&[("s10", "echo s10 >> \"$MASON_TEST_MARK\"")]);
    let cache = tempfile::tempdir().unwrap();
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("mark");
    let env = [
        ("MASON_TASK_CACHE", cache.path().to_str().unwrap()),
        ("MASON_EXIT_CACHE", "1"),
        ("MASON_TEST_MARK", mark.to_str().unwrap()),
    ];
    let p = r.path();
    let (_, code) = r.run(&env);
    assert_eq!(code, 0);
    let (out, _) = r.run(&env);
    assert!(out.lines().any(|l| l == "PASS s10 (cached)"), "{out}");
    assert_eq!(runs_of(&mark, "s10"), 1);

    // A tracked file edited.
    std::fs::write(p.join("README"), "changed\n").unwrap();
    let (out, code) = r.run(&env);
    assert_eq!(code, 0);
    assert!(out.lines().any(|l| l == "PASS s10"), "{out}");
    assert_eq!(runs_of(&mark, "s10"), 2);

    // An untracked file added.
    std::fs::write(p.join("new.txt"), "x\n").unwrap();
    let (out, _) = r.run(&env);
    assert!(out.lines().any(|l| l == "PASS s10"), "{out}");
    assert_eq!(runs_of(&mark, "s10"), 3);

    // The script itself edited (the tree changes with it, and the key holds its content too).
    let mut body = std::fs::read_to_string(p.join("scripts/exit/s10.sh")).unwrap();
    body.push_str("# edited\n");
    std::fs::write(p.join("scripts/exit/s10.sh"), body).unwrap();
    let (out, _) = r.run(&env);
    assert!(out.lines().any(|l| l == "PASS s10"), "{out}");
    assert_eq!(runs_of(&mark, "s10"), 4);

    // A new commit.
    git(p, &["add", "-A"]);
    git(p, &["commit", "-q", "-m", "more"]);
    let (out, _) = r.run(&env);
    assert!(out.lines().any(|l| l == "PASS s10"), "{out}");
    assert_eq!(runs_of(&mark, "s10"), 5);
    // And the same tree again is kept.
    let (out, _) = r.run(&env);
    assert!(out.lines().any(|l| l == "PASS s10 (cached)"), "{out}");
}

#[test]
fn a_cached_pass_is_shown_even_when_the_budget_is_spent() {
    let r = Repo::new(&[("s10", "exit 0"), ("s11", "exit 0")]);
    let cache = tempfile::tempdir().unwrap();
    let env = [
        ("MASON_TASK_CACHE", cache.path().to_str().unwrap()),
        ("MASON_EXIT_CACHE", "1"),
    ];
    let (_, code) = r.run(&env);
    assert_eq!(code, 0);
    let (out, code) = r.run(&[
        ("MASON_TASK_CACHE", cache.path().to_str().unwrap()),
        ("MASON_EXIT_CACHE", "1"),
        ("MASON_RUN_BUDGET_S", "1"),
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(out.lines().any(|l| l == "PASS s10 (cached)"), "{out}");
    assert!(out.lines().any(|l| l == "PASS s11 (cached)"), "{out}");
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: 2 passed, 0 failed, 0 not run (time budget 1 s)"),
        "{out}"
    );
}

#[test]
fn without_a_budget_or_a_cache_the_output_is_what_it_was() {
    let r = Repo::new(&[("s10", "exit 0"), ("s11", "exit 0")]);
    let (out, code) = r.run(&[]);
    assert_eq!(code, 0);
    assert_eq!(verdicts(&out), "PASS s10\nPASS s11\n");
    assert_eq!(lines_with(&out, "MASON-EXIT-TIME ").len(), 2);
    // A cache directory that does not exist (a remote run's coordinator path) is not used.
    let (out, code) = r.run(&[
        ("MASON_TASK_CACHE", "/nonexistent/mason/cache"),
        ("MASON_EXIT_CACHE", "1"),
    ]);
    assert_eq!(code, 0);
    assert_eq!(verdicts(&out), "PASS s10\nPASS s11\n");
    assert_eq!(lines_with(&out, "MASON-EXIT-TIME ").len(), 2);

    let r = Repo::new(&[("s10", "echo boom; exit 1"), ("s11", "exit 0")]);
    let (out, code) = r.run(&[]);
    assert_ne!(code, 0);
    assert_eq!(verdicts(&out), "FAIL s10\n    | boom\nPASS s11\n");
    assert_eq!(lines_with(&out, "MASON-EXIT-TIME ").len(), 2);
}

#[test]
fn a_test_step_keeps_no_passes_without_the_check_opt_in() {
    // A test step has MASON_TASK_CACHE but not MASON_EXIT_CACHE: its verdict counts only what
    // it ran, so nothing is recorded or read.
    let r = Repo::new(&[("s10", "echo s10 >> \"$MASON_TEST_MARK\"")]);
    let cache = tempfile::tempdir().unwrap();
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("mark");
    let env = [
        ("MASON_TASK_CACHE", cache.path().to_str().unwrap()),
        ("MASON_TEST_MARK", mark.to_str().unwrap()),
    ];
    let (out, code) = r.run(&env);
    assert_eq!(code, 0, "{out}");
    let (out, code) = r.run(&env);
    assert_eq!(code, 0, "{out}");
    assert_eq!(verdicts(&out), "PASS s10\n");
    assert_eq!(lines_with(&out, "MASON-EXIT-TIME ").len(), 1);
    assert_eq!(runs_of(&mark, "s10"), 2);
    assert!(
        std::fs::read_dir(cache.path()).unwrap().next().is_none(),
        "nothing written to the task cache"
    );
}

#[test]
fn a_runner_off_this_mac_skips_the_passes_the_coordinator_sends_and_reports_new_ones() {
    let r = Repo::new(&[
        ("s10", "echo s10 >> \"$MASON_TEST_MARK\""),
        ("s11", "echo s11 >> \"$MASON_TEST_MARK\""),
        ("s12", "echo s12 >> \"$MASON_TEST_MARK\""),
    ]);
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("mark");
    let base = [
        ("MASON_EXIT_CACHE", "1"),
        ("MASON_EXIT_TREE_KEY", "coordinator-tree"),
        ("MASON_TEST_MARK", mark.to_str().unwrap()),
    ];
    // The first run reports the key of each pass.
    let (out, code) = r.run(&base);
    assert_eq!(code, 0, "{out}");
    let keys: Vec<String> = lines_with(&out, "MASON-EXIT-KEY ")
        .iter()
        .map(|l| l.trim_start_matches("MASON-EXIT-KEY ").to_string())
        .collect();
    assert_eq!(keys.len(), 3, "{out}");
    assert_eq!(runs_of(&mark, "s10"), 1);

    // The coordinator sends the first script's key: the rest run, that one does not.
    let sent = keys[0].clone();
    let mut env = base.to_vec();
    env.push(("MASON_EXIT_PASSES", sent.as_str()));
    let (out, code) = r.run(&env);
    assert_eq!(code, 0, "{out}");
    assert!(out.lines().any(|l| l == "PASS s10 (cached)"), "{out}");
    assert!(out.lines().any(|l| l == "PASS s11"), "{out}");
    assert_eq!(runs_of(&mark, "s10"), 1, "a kept pass is not run again");
    assert_eq!(runs_of(&mark, "s11"), 2);

    // A key made for another tree matches nothing.
    let mut env = base.to_vec();
    env[1] = ("MASON_EXIT_TREE_KEY", "another-tree");
    env.push(("MASON_EXIT_PASSES", sent.as_str()));
    let (out, _) = r.run(&env);
    assert!(!out.contains("(cached)"), "{out}");

    // A test step (no MASON_EXIT_CACHE) ignores the keys and reports none.
    let env = [
        ("MASON_EXIT_TREE_KEY", "coordinator-tree"),
        ("MASON_EXIT_PASSES", sent.as_str()),
        ("MASON_TEST_MARK", mark.to_str().unwrap()),
    ];
    let (out, _) = r.run(&env);
    assert!(
        !out.contains("(cached)") && !out.contains("MASON-EXIT-KEY"),
        "{out}"
    );
}

/// A script that waits for a file nobody writes runs into whatever limit it is given.
const WAITS: &str = "while [ ! -e never-written ]; do sleep 0.1; done";

#[test]
fn a_script_over_its_limit_is_not_run_in_a_check_and_the_rest_still_run() {
    let r = Repo::new(&[("s10", WAITS), ("s11", "exit 0")]);
    let (out, code) = r.run(&[
        ("MASON_EXIT_IN_CHECK", "1"),
        ("MASON_EXIT_SCRIPT_LIMIT_S", "5"),
        ("MASON_RUN_BUDGET_S", "3600"),
    ]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.lines()
            .any(|l| l == "NOT RUN s10 (over 5 s, too slow for a check)"),
        "{out}"
    );
    assert!(lines_with(&out, "FAIL").is_empty(), "{out}");
    assert!(out.lines().any(|l| l == "PASS s11"), "{out}");
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: 1 passed, 0 failed, 1 not run (time budget 3600 s)"),
        "{out}"
    );
}

#[test]
fn a_script_over_its_limit_is_a_failure_outside_a_check() {
    let r = Repo::new(&[("s10", WAITS)]);
    let (out, code) = r.run(&[("MASON_EXIT_SCRIPT_LIMIT_S", "1")]);
    assert_ne!(code, 0, "{out}");
    assert!(out.lines().any(|l| l == "FAIL s10 (over 1 s)"), "{out}");
    assert!(lines_with(&out, "NOT RUN").is_empty(), "{out}");
}

#[test]
fn in_a_check_only_the_per_script_limit_makes_a_script_not_run() {
    // A script that exits 124 by itself failed; one the run's budget cut short is out of time (still red).
    let r = Repo::new(&[("s10", "exit 124"), ("s11", WAITS)]);
    let (out, code) = r.run(&[
        ("MASON_EXIT_IN_CHECK", "1"),
        ("MASON_RUN_BUDGET_S", "6"),
        ("MASON_RUN_BUDGET_MARGIN_S", "0"),
        ("MASON_RUN_BUDGET_FLOOR_S", "1"),
    ]);
    assert_ne!(code, 0, "{out}");
    assert_eq!(lines_with(&out, "FAIL s10").len(), 1, "{out}");
    assert_eq!(lines_with(&out, "FAIL s11").len(), 1, "{out}");
    assert!(lines_with(&out, "NOT RUN").is_empty(), "{out}");
}

#[test]
fn the_scripts_get_the_tests_ran_flag_but_not_the_runners_own_settings() {
    let r = Repo::new(&[(
        "s10",
        "[ -z \"${MASON_EXIT_IN_CHECK:-}${MASON_EXIT_CACHE:-}${MASON_EXIT_TREE_KEY:-}${MASON_EXIT_PASSES:-}\" ] \
         && [ \"${MASON_TESTS_ALREADY_RAN:-}\" = 1 ]",
    )]);
    let (out, code) = r.run(&[
        ("MASON_EXIT_IN_CHECK", "1"),
        ("MASON_TESTS_ALREADY_RAN", "1"),
        ("MASON_EXIT_CACHE", "1"),
        ("MASON_EXIT_TREE_KEY", "coordinator-tree"),
        ("MASON_EXIT_PASSES", "none"),
    ]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn the_scripts_do_not_inherit_what_the_run_selected_them_from() {
    let r = Repo::new(&[(
        "s10",
        "[ -z \"${MASON_EXIT_ONLY+set}${MASON_EXIT_SELECTION_FILE+set}${MASON_EXIT_SHARD+set}\" ]",
    )]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("selection.txt");
    std::fs::write(&file, "scripts/exit/s10.sh\n").unwrap();
    let file = file.to_str().unwrap();
    // A list of names wins over a selection file, and a shard splits either.
    for env in [
        &[
            ("MASON_EXIT_ONLY", "scripts/exit/s10.sh"),
            ("MASON_EXIT_SELECTION_FILE", file),
        ][..],
        &[
            ("MASON_EXIT_SELECTION_FILE", file),
            ("MASON_EXIT_SHARD", "1/1"),
        ][..],
    ] {
        let (out, code) = r.run(env);
        assert_eq!(code, 0, "{env:?} {out}");
        assert_eq!(verdicts(&out), "PASS s10\n", "{env:?}");
    }
}

#[test]
fn a_pass_without_the_cargo_parts_is_not_kept_for_a_run_that_has_them() {
    let r = Repo::new(&[("s10", "exit 0")]);
    let cache = tempfile::tempdir().unwrap();
    let env = [
        ("MASON_TASK_CACHE", cache.path().to_str().unwrap()),
        ("MASON_EXIT_CACHE", "1"),
    ];
    let mut without_cargo_parts = env.to_vec();
    without_cargo_parts.push(("MASON_TESTS_ALREADY_RAN", "1"));
    let (_, code) = r.run(&without_cargo_parts);
    assert_eq!(code, 0);
    let (out, _) = r.run(&env);
    assert!(out.lines().any(|l| l == "PASS s10"), "{out}");
}

#[test]
fn a_fast_track_list_runs_only_the_scripts_it_names() {
    // The change adds all three, so the selector alone would run all three.
    let r = Repo::new(&[("s10", "exit 0"), ("s11", "exit 1"), ("s12", "exit 0")]);
    let (out, code) = r.run(&[(
        "MASON_EXIT_ONLY",
        "scripts/exit/s10.sh scripts/exit/s12.sh scripts/exit/s99.sh",
    )]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        lines_with(&out, "PASS "),
        vec!["PASS s10", "PASS s12"],
        "{out}"
    );
    assert!(lines_with(&out, "FAIL ").is_empty(), "{out}");
    // Without the list the selector runs every script the change adds.
    let (out, code) = r.run(&[]);
    assert_ne!(code, 0, "{out}");
    assert_eq!(lines_with(&out, "FAIL s11").len(), 1, "{out}");
}

const MARK: &str = "# mason: cargo-only";

fn cargo_only_helper() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/cargo-only.sh")
}

/// A cargo-only script body: the mark, the usual preamble, one cargo test line and an echo.
fn cargo_only(line: &str) -> String {
    format!(
        "# SPDX\n{MARK}\nset -euo pipefail\ncd \"$(dirname \"$0\")/../..\"\n{line}\necho \"done\""
    )
}

#[test]
fn a_cargo_only_script_the_cargo_run_passed_is_answered_from_it_and_not_run() {
    // The script would fail if it ran: `cargo` is not a command here.
    let ran = "cargo test -q -p nothing --test nothing";
    let r = Repo::new(&[
        ("s10", cargo_only(ran).as_str()),
        ("s11", cargo_only(ran).as_str()),
    ]);
    let (out, code) = r.run(&[("MASON_CARGO_ONLY_PASSED", "s10 s99")]);
    assert!(
        out.lines().any(|l| l == "PASS s10 (from cargo-workspace)"),
        "{out}"
    );
    // s11 is not in the list (its tests failed or did not run): it runs, whole, and fails.
    assert!(out.lines().any(|l| l == "FAIL s11"), "{out}");
    assert_ne!(code, 0, "{out}");
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: 1 script(s) answered from the cargo-workspace run"),
        "{out}"
    );
}

/// #1582: with the cargo suite still running, a marked script is deferred: it prints a deferred
/// PASS and does not run; an unmarked script runs as usual.
#[test]
fn a_cargo_only_script_is_deferred_and_never_run_when_cargo_runs_beside() {
    let ran = "cargo test -q -p nothing --test nothing";
    let r = Repo::new(&[
        ("s10", cargo_only(ran).as_str()),
        ("s11", "# SPDX\necho plain\n"),
    ]);
    let (out, code) = r.run(&[("MASON_CARGO_ONLY_DEFER", "1")]);
    assert!(
        out.lines()
            .any(|l| l == "PASS s10 (deferred to cargo-workspace)"),
        "{out}"
    );
    assert!(out.lines().any(|l| l == "PASS s11"), "{out}");
    assert_eq!(code, 0, "{out}");
}

#[test]
fn without_the_cargo_results_a_cargo_only_script_runs_whole_as_the_landing_tier_does() {
    // The landing run is never given MASON_CARGO_ONLY_PASSED.
    let r = Repo::new(&[("s10", cargo_only("cargo test -q -p nothing").as_str())]);
    let (out, code) = r.run(&[]);
    assert_ne!(code, 0, "{out}");
    assert!(out.lines().any(|l| l == "FAIL s10"), "{out}");
    assert!(!out.contains("from cargo-workspace"), "{out}");
}

#[test]
fn a_script_with_other_lines_runs_even_when_listed_and_marked() {
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("mark");
    let body = format!("# SPDX\n{MARK}\necho s10 >> \"$MASON_TEST_MARK\"\ncargo test -p nothing");
    let r = Repo::new(&[("s10", body.as_str())]);
    let (out, _) = r.run(&[
        ("MASON_CARGO_ONLY_PASSED", "s10"),
        ("MASON_TEST_MARK", mark.to_str().unwrap()),
    ]);
    assert_eq!(runs_of(&mark, "s10"), 1, "{out}");
    assert!(!out.contains("from cargo-workspace"), "{out}");
}

fn problems(body: &str) -> String {
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), body).unwrap();
    let o = Command::new("bash")
        .arg(cargo_only_helper())
        .arg("problems")
        .arg(f.path())
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn the_guard_accepts_only_cargo_test_lines_under_the_mark() {
    let good = cargo_only("cargo test -q -p mason-daemon --test holds");
    assert_eq!(problems(&good), "");
    let two = format!("{good}\ncargo test -q -p mason-daemon --test it crash::\n");
    assert_eq!(problems(&two), "");
    assert!(problems("cargo test -p x\n").contains("not marked"));
    for extra in [
        "cargo build -q -p x",
        "cargo test -p x | tail -3",
        "cargo test -p x > /dev/null",
        "cargo test -p x; true",
        "cargo test -p $PKG",
        "if true; then cargo test -p x; fi",
        "bash other.sh",
    ] {
        let why = problems(&format!("{good}\n{extra}\n"));
        assert!(why.contains("more than cargo test"), "{extra}: {why}");
    }
    assert!(problems(&format!("# SPDX\n{MARK}\necho \"hi\"\n")).contains("no cargo test line"));
}

/// A repository with `scripts` and a fake `cargo` that prints `cargo_out` and exits `cargo_rc`.
fn run_extras(scripts: &[(&str, &str)], cargo_out: &str, cargo_rc: i32) -> (String, i32) {
    run_extras_within(None, scripts, cargo_out, cargo_rc)
}

/// [`run_extras`] with `MASON_CARGO_ONLY_BUDGET_S` set, or left to the script's default.
fn run_extras_within(
    budget_s: Option<u64>,
    scripts: &[(&str, &str)],
    cargo_out: &str,
    cargo_rc: i32,
) -> (String, i32) {
    let r = Repo::new(scripts);
    let bin = tempfile::tempdir().unwrap();
    std::fs::write(
        bin.path().join("cargo"),
        format!("#!/bin/sh\ncat <<'EOT'\n{cargo_out}\nEOT\nexit {cargo_rc}\n"),
    )
    .unwrap();
    Command::new("chmod")
        .arg("+x")
        .arg(bin.path().join("cargo"))
        .status()
        .unwrap();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new("bash");
    cmd.arg(cargo_only_helper())
        .arg("run")
        .current_dir(r.path())
        .env("MASON_BASE", &r.base)
        .env("MASON_CARGO_ONLY_EXTRAS", "1")
        .env("PATH", path)
        .env_remove("MASON_EXIT_ONLY")
        .env_remove("MASON_EXIT_SELECTION_FILE")
        .env_remove("MASON_CARGO_ONLY_BUDGET_S");
    if let Some(b) = budget_s {
        cmd.env("MASON_CARGO_ONLY_BUDGET_S", b.to_string());
    }
    let o = cmd.output().unwrap();
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        o.status.code().unwrap_or(-1),
    )
}

const OK3: &str = "test a::b ... ok\ntest result: ok. 3 passed; 0 failed; 0 ignored";

#[test]
fn the_cargo_run_adds_a_marked_scripts_tests_and_reports_it_passed() {
    let one = cargo_only("cargo test -q -p x --test y");
    let other = "# SPDX\ncargo test -p x\necho more";
    let (out, code) = run_extras(&[("s10", one.as_str()), ("s11", other)], OK3, 0);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.lines().any(|l| l == "test cargo-only/s10 ... ok"),
        "{out}"
    );
    assert!(
        !out.contains("s11"),
        "an unmarked script is left to its own run: {out}"
    );
}

#[test]
fn a_marked_script_whose_test_fails_or_does_not_run_is_failed() {
    let one = cargo_only("cargo test -q -p x --test y");
    let (out, code) = run_extras(&[("s10", one.as_str())], "test a::b ... FAILED", 101);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("MASON-CARGO-ONLY s10 FAILED (a cargo test line failed"),
        "{out}"
    );
    assert!(!out.contains("cargo-only/s10"), "{out}");
    let none = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out";
    let (out, code) = run_extras(&[("s10", one.as_str())], none, 0);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("MASON-CARGO-ONLY s10 FAILED (ran no test"),
        "{out}"
    );
}

#[test]
fn a_script_past_the_extras_budget_is_left_to_the_exit_scripts() {
    // Cargo would fail if it were called: a script left out is neither passed nor failed.
    let one = cargo_only("cargo test -q -p x --test y");
    let (out, code) = run_extras_within(Some(0), &[("s10", one.as_str())], "boom", 101);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("cargo-only: s10 left to the exit scripts"),
        "{out}"
    );
    assert!(!out.contains("cargo-only/s10"), "{out}");
    assert!(!out.contains("MASON-CARGO-ONLY"), "{out}");
}

#[test]
fn the_extras_do_nothing_unless_exit_scripts_run_beside_the_cargo_suite() {
    let r = Repo::new(&[("s10", cargo_only("cargo test -q -p x").as_str())]);
    let o = Command::new("bash")
        .arg(cargo_only_helper())
        .arg("run")
        .current_dir(r.path())
        .env("MASON_BASE", &r.base)
        .env_remove("MASON_CARGO_ONLY_EXTRAS")
        .output()
        .unwrap();
    assert!(o.status.success());
    assert!(o.stdout.is_empty());
}

/// Like [`run_extras`], with a fake cargo that logs each call's arguments to a file and prints
/// one passing test per filter it was given (or one test when it got none), failing when an
/// argument is `bad::`. Returns (stdout, exit code, the calls, one per line).
fn run_extras_counting(scripts: &[(&str, &str)]) -> (String, i32, Vec<String>) {
    let r = Repo::new(scripts);
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("calls.log");
    let fake = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nfor a in \"$@\"; do if [ \"$a\" = bad:: ]; then echo 'test bad::t ... FAILED'; exit 101; fi; done\n\
         seen=0; after=0\nfor a in \"$@\"; do if [ $after = 1 ] && [ $a != gone ]; then echo \"test ${{a}}x ... ok\"; seen=1; fi; if [ \"$a\" = -- ]; then after=1; fi; done\n\
         [ $seen = 1 ] || echo 'test plain ... ok'\necho 'test result: ok. 1 passed; 0 failed'\n",
        log.display()
    );
    std::fs::write(bin.path().join("cargo"), fake).unwrap();
    Command::new("chmod")
        .arg("+x")
        .arg(bin.path().join("cargo"))
        .status()
        .unwrap();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let o = Command::new("bash")
        .arg(cargo_only_helper())
        .arg("run")
        .current_dir(r.path())
        .env("MASON_BASE", &r.base)
        .env("MASON_CARGO_ONLY_EXTRAS", "1")
        .env("PATH", path)
        .env_remove("MASON_EXIT_ONLY")
        .env_remove("MASON_EXIT_SELECTION_FILE")
        .env_remove("MASON_CARGO_ONLY_BUDGET_S")
        .output()
        .unwrap();
    let calls = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        o.status.code().unwrap_or(-1),
        calls,
    )
}

#[test]
fn lines_with_one_target_selection_share_one_cargo_call() {
    let a = cargo_only("cargo test -q -p d --test it -- one::\ncargo test -q -p d --test it two::");
    let b = cargo_only("cargo test -q -p d --test it -- one::");
    let c = cargo_only("cargo test -q -p d --lib three::\ncargo test -q -p d --test it four::");
    let (out, code, calls) = run_extras_counting(&[
        ("s10", a.as_str()),
        ("s11", b.as_str()),
        ("s12", c.as_str()),
    ]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(calls.len(), 2, "{calls:?}");
    for id in ["s10", "s11", "s12"] {
        assert!(
            out.lines()
                .any(|l| l == format!("test cargo-only/{id} ... ok")),
            "{out}"
        );
    }
}

#[test]
fn a_red_grouped_run_is_repeated_per_line_to_name_the_failing_script() {
    let good = cargo_only("cargo test -q -p d --test it -- one::");
    let bad = cargo_only("cargo test -q -p d --test it -- bad::");
    let (out, code, calls) = run_extras_counting(&[("s10", good.as_str()), ("s11", bad.as_str())]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        calls.len(),
        3,
        "one grouped call, then one per line: {calls:?}"
    );
    assert!(out.contains("MASON-CARGO-ONLY s11 FAILED"), "{out}");
    assert!(
        out.lines().any(|l| l == "test cargo-only/s10 ... ok"),
        "{out}"
    );
}

#[test]
fn a_filter_that_matches_nothing_repeats_only_its_own_line() {
    let a = cargo_only("cargo test -q -p d --test it -- one::");
    let b = cargo_only("cargo test -q -p d --test it -- gone two::");
    let c = cargo_only("cargo test -q -p d --test it -- three::");
    let (out, code, calls) = run_extras_counting(&[
        ("s10", a.as_str()),
        ("s11", b.as_str()),
        ("s12", c.as_str()),
    ]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        calls.len(),
        2,
        "the grouped call, then s11's line: {calls:?}"
    );
    for id in ["s10", "s11", "s12"] {
        assert!(
            out.lines()
                .any(|l| l == format!("test cargo-only/{id} ... ok")),
            "{out}"
        );
    }
}

#[test]
fn the_selection_files_order_is_kept() {
    let r = Repo::new(&[("s10", "exit 0"), ("s11", "exit 0"), ("s12", "exit 0")]);
    std::fs::create_dir_all(r.path().join(".mason")).unwrap();
    std::fs::write(
        r.path().join(".mason/exit-selection.txt"),
        "# why\nscripts/exit/s12.sh\nscripts/exit/s10.sh\nscripts/exit/s12.sh\n",
    )
    .unwrap();
    // A GitHub shard plans by weight and name, and still runs in the selection's order.
    for env in [&[][..], &[("MASON_EXIT_SHARD", "1/1")][..]] {
        let (out, code) = r.run(env);
        assert_eq!(code, 0, "{out}");
        assert_eq!(verdicts(&out), "PASS s12\nPASS s10\n", "{env:?}");
    }
}

/// A script that says it started and waits for the other one to: it ends only when both run at
/// once (the per-script limit ends it otherwise).
fn meets(own: &str, other: &str) -> String {
    format!(
        "touch \"$MASON_TEST_MARK/{own}\"\nuntil [ -e \"$MASON_TEST_MARK/{other}\" ]; do sleep 0.1; done"
    )
}

#[test]
fn n_scripts_run_side_by_side_and_each_reports() {
    let (a, b) = (meets("a", "b"), meets("b", "a"));
    let r = Repo::new(&[("s10", &a), ("s11", &b)]);
    let marks = tempfile::tempdir().unwrap();
    let (out, code) = r.run(&[
        ("MASON_EXIT_JOBS", "2"),
        ("MASON_EXIT_SCRIPT_LIMIT_S", "60"),
        ("MASON_TEST_MARK", marks.path().to_str().unwrap()),
    ]);
    assert_eq!(code, 0, "{out}");
    for id in ["s10", "s11"] {
        assert!(out.lines().any(|l| l == format!("PASS {id}")), "{out}");
        assert_eq!(
            lines_with(&out, &format!("MASON-EXIT-TIME {id} ")).len(),
            1,
            "{out}"
        );
    }
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: side by side: at most 2 at a time, 2 ran together"),
        "{out}"
    );
}

#[test]
fn the_suite_key_jobs_reaches_the_runner_and_scripts_run_side_by_side() {
    let (a, b) = (meets("a", "b"), meets("b", "a"));
    let r = Repo::new(&[("s10", &a), ("s11", &b)]);
    let marks = tempfile::tempdir().unwrap();
    let mut suite = mason_testing::Suite::new(
        "exit-scripts-landing",
        &format!("bash '{}'", runner().display()),
        mason_testing::ParserKind::Regex,
    );
    suite.jobs = 2;
    let list = ["s10", "s11"].map(|i| format!("scripts/exit/{i}.sh"));
    let (narrowed, _) = mason_daemon::suites::narrow_exit_for_landing(&suite, &list).unwrap();
    let o = Command::new("sh")
        .args(["-c", &narrowed.command])
        .current_dir(r.path())
        .env_remove("MASON_EXIT_JOBS")
        .env_remove("MASON_EXIT_SHARD")
        .env_remove("MASON_EXIT_SELECTION_FILE")
        .env_remove("MASON_EXIT_CACHE")
        .env_remove("MASON_RUN_BUDGET_S")
        .env("MASON_EXIT_SCRIPT_LIMIT_S", "60")
        .env("MASON_TEST_MARK", marks.path())
        .output()
        .expect("the runner starts");
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}");
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: side by side: at most 2 at a time, 2 ran together"),
        "{out}"
    );
}

#[test]
fn a_script_marked_alone_runs_by_itself() {
    let other =
        "m=$MASON_TEST_MARK\n[ ! -e \"$m/alone\" ] || echo started-beside >> \"$m/overlap\"\n\
                 touch \"$m/running.$$\"\nsleep 1\nrm -f \"$m/running.$$\"";
    let alone = "# mason: alone\nm=$MASON_TEST_MARK\ntouch \"$m/alone\"\n\
                 ls \"$m\" | grep running >> \"$m/overlap\"\nsleep 1\n\
                 ls \"$m\" | grep running >> \"$m/overlap\"\nrm -f \"$m/alone\"";
    let r = Repo::new(&[
        ("s10", other),
        ("s11", alone),
        ("s12", other),
        ("s13", other),
    ]);
    let marks = tempfile::tempdir().unwrap();
    let (out, code) = r.run(&[
        ("MASON_EXIT_JOBS", "3"),
        ("MASON_TEST_MARK", marks.path().to_str().unwrap()),
    ]);
    assert_eq!(code, 0, "{out}");
    let overlap = std::fs::read_to_string(marks.path().join("overlap")).unwrap_or_default();
    assert_eq!(overlap, "", "{out}");
    assert_eq!(lines_with(&out, "PASS ").len(), 4, "{out}");
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: side by side: at most 3 at a time, 2 ran together"),
        "{out}"
    );
}

#[test]
fn the_budget_still_cuts_and_reports_not_run() {
    let r = Repo::new(&[
        ("s10", "sleep 300"),
        ("s11", "sleep 300"),
        ("s12", "exit 0"),
    ]);
    let (out, code) = r.run(&[
        ("MASON_EXIT_JOBS", "2"),
        ("MASON_RUN_BUDGET_S", "4"),
        ("MASON_RUN_BUDGET_MARGIN_S", "0"),
        ("MASON_RUN_BUDGET_FLOOR_S", "2"),
    ]);
    assert_ne!(code, 0, "{out}");
    for id in ["s10", "s11"] {
        let cut = format!("FAIL {id} (not run: out of time; cut at the run's time budget");
        assert!(out.lines().any(|l| l.starts_with(&cut)), "{out}");
    }
    assert!(
        out.lines().any(|l| l == format!("FAIL s12 {NOT_RUN}")),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: 0 passed, 0 failed, 3 not run (time budget 4 s)"),
        "{out}"
    );
    assert!(
        out.lines()
            .any(|l| l == "exit-scripts: side by side: at most 2 at a time, 2 ran together"),
        "{out}"
    );
}

/// A scratch directory for the shim tests: a fake `cargo` in `fake/` that records its calls, and
/// cargo shims written by `scripts/cargo-only.sh shim`.
struct Shims {
    dir: tempfile::TempDir,
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Kills the child's whole process group when the test ends, however it ends.
struct Group(std::process::Child);

impl Drop for Group {
    fn drop(&mut self) {
        let _ = killpg(Pid::from_raw(self.0.id() as i32), Signal::SIGKILL);
        let _ = self.0.wait();
    }
}

/// Runs `c` in a process group of its own with few processes to spare, so a shim that calls
/// itself cannot exhaust the machine; a call that does not end is killed and fails the test.
/// Returns (exit code, stdout and stderr).
fn run_bounded(c: &Command, out: &Path) -> (i32, String) {
    let user = Command::new("sh")
        .args(["-c", "ps -U \"$(id -u)\" -o pid= | wc -l"])
        .output()
        .unwrap();
    let running: u32 = String::from_utf8_lossy(&user.stdout)
        .trim()
        .parse()
        .unwrap();
    let mut b = Command::new("bash");
    b.args(["-c", "ulimit -S -u \"$0\" 2>/dev/null; exec \"$@\""])
        .arg((running + 300).to_string())
        .arg(c.get_program())
        .args(c.get_args());
    if let Some(d) = c.get_current_dir() {
        b.current_dir(d);
    }
    for (k, v) in c.get_envs() {
        match v {
            Some(v) => b.env(k, v),
            None => b.env_remove(k),
        };
    }
    for k in [
        "MASON_CARGO_SHIM_DEPTH",
        "MASON_CARGO_SHIM_LOG",
        "MASON_CARGO_SHIM_COUNT",
        "MASON_CARGO_RUN_LOG",
    ] {
        b.env_remove(k);
    }
    // A file, not a pipe: a process left behind would hold a pipe open.
    let file = std::fs::File::create(out).unwrap();
    b.stdin(Stdio::null())
        .stdout(file.try_clone().unwrap())
        .stderr(file)
        .process_group(0);
    let mut g = Group(b.spawn().unwrap());
    // Only a guard against a hang, far longer than any call here takes.
    for _ in 0..1200 {
        if let Some(status) = g.0.try_wait().unwrap() {
            let text = std::fs::read_to_string(out).unwrap_or_default();
            return (status.code().unwrap_or(-1), text);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!(
        "the call did not end:\n{}",
        std::fs::read_to_string(out).unwrap_or_default()
    );
}

impl Shims {
    fn new() -> Shims {
        let s = Shims {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(s.path("fake")).unwrap();
        executable(
            &s.path("fake/cargo"),
            &format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\necho 'test result: ok. 1 passed; 0 failed'\n",
                s.path("calls.log").display()
            ),
        );
        s
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Writes a shim into the directory `name` and returns that directory.
    fn shim(&self, name: &str) -> PathBuf {
        let d = self.path(name);
        let ok = Command::new("bash")
            .arg(cargo_only_helper())
            .arg("shim")
            .arg(&d)
            .status()
            .unwrap()
            .success();
        assert!(ok, "the shim is written");
        d
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

/// `dirs` in front of this process's PATH.
fn path_with(dirs: &[&Path]) -> std::ffi::OsString {
    let ambient = std::env::var_os("PATH").unwrap_or_default();
    let all = dirs
        .iter()
        .map(|d| d.to_path_buf())
        .chain(std::env::split_paths(&ambient));
    std::env::join_paths(all).unwrap()
}

#[test]
fn a_shim_given_another_shim_as_the_real_cargo_runs_the_real_one() {
    for sub in ["build", "test"] {
        let s = Shims::new();
        let (inner, outer) = (s.shim("inner"), s.shim("outer"));
        let mut c = Command::new(inner.join("cargo"));
        c.arg(sub)
            .env("PATH", path_with(&[&inner, &outer, &s.path("fake")]))
            .env("MASON_REAL_CARGO", outer.join("cargo"));
        let (code, out) = run_bounded(&c, &s.path("out"));
        assert_eq!(code, 0, "{sub}: {out}");
        assert_eq!(s.calls(), [sub], "{out}");
    }
}

#[test]
fn a_runner_inside_a_runner_reaches_the_real_cargo() {
    let r = Repo::new(&[("s10", "cargo test -q -p x")]);
    let s = Shims::new();
    let outer = s.shim("outer");
    let mut c = Command::new("bash");
    c.arg(runner())
        .current_dir(r.path())
        .env("MASON_BASE", &r.base)
        .env("MASON_EXIT_ONLY", "scripts/exit/s10.sh")
        .env_remove("MASON_EXIT_SHARD")
        .env_remove("MASON_RUN_BUDGET_S")
        .env_remove("MASON_EXIT_CACHE")
        .env("PATH", path_with(&[&outer]))
        .env("MASON_REAL_CARGO", s.path("fake/cargo"));
    let (code, out) = run_bounded(&c, &s.path("out"));
    assert_eq!(code, 0, "{out}");
    assert!(out.lines().any(|l| l == "PASS s10"), "{out}");
    assert_eq!(s.calls(), ["test -q -p x"], "{out}");
}

#[test]
fn a_shim_with_only_shims_on_the_path_fails_and_does_not_loop() {
    let s = Shims::new();
    let (inner, outer) = (s.shim("inner"), s.shim("outer"));
    // Only what a shim needs, so no cargo of this machine is found.
    let tools = s.path("tools");
    std::fs::create_dir(&tools).unwrap();
    for t in ["bash", "head", "grep"] {
        let o = Command::new("sh")
            .args(["-c", &format!("command -v {t}")])
            .output()
            .unwrap();
        let real = String::from_utf8(o.stdout).unwrap();
        std::os::unix::fs::symlink(real.trim(), tools.join(t)).unwrap();
    }
    for sub in ["build", "test"] {
        let mut c = Command::new(inner.join("cargo"));
        c.arg(sub)
            .env(
                "PATH",
                std::env::join_paths([&inner, &outer, &tools]).unwrap(),
            )
            .env("MASON_REAL_CARGO", outer.join("cargo"));
        let (code, out) = run_bounded(&c, &s.path("out"));
        assert_eq!(code, 127, "{sub}: {out}");
        assert!(out.contains("cargo shim: no real cargo on PATH"), "{out}");
    }
}

#[test]
fn a_shim_that_reaches_itself_through_another_program_stops_at_the_nesting_limit() {
    let s = Shims::new();
    let shim = s.shim("shim");
    // No marker: the shim takes it for a real cargo, and it calls the shim again.
    let back = s.path("back");
    executable(
        &back,
        &format!(
            "#!/bin/sh\nexec '{}' \"$@\"\n",
            shim.join("cargo").display()
        ),
    );
    let mut c = Command::new(shim.join("cargo"));
    c.arg("build").env("MASON_REAL_CARGO", &back);
    let (code, out) = run_bounded(&c, &s.path("out"));
    assert_eq!(code, 127, "{out}");
    assert!(out.contains("a shim is calling itself"), "{out}");
}

/// The processes the fake scripts below recorded in `marks`. Dropping it kills any still there,
/// so a red run leaves nothing behind.
struct Recorded<'a>(&'a Path);

impl Recorded<'_> {
    fn pids(&self) -> Vec<Pid> {
        std::fs::read_to_string(self.0.join("pids"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok().map(Pid::from_raw))
            .collect()
    }

    /// Waits for `want` pids to be recorded; the deadline only guards against a hang.
    fn wait_for(&self, want: usize) {
        for _ in 0..1200 {
            if self.pids().len() >= want {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the scripts recorded {:?}, not {want} pids", self.pids());
    }

    /// Those still running. A killed orphan is a zombie until init collects it, so it gets a
    /// moment; the ones asked about here would otherwise run for two minutes.
    fn alive(&self) -> Vec<Pid> {
        let mut alive = self.pids();
        for _ in 0..200 {
            alive.retain(|p| nix::sys::signal::kill(*p, None).is_ok());
            if alive.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        alive
    }
}

impl Drop for Recorded<'_> {
    fn drop(&mut self) {
        for p in self.pids() {
            let _ = nix::sys::signal::kill(p, Signal::SIGKILL);
        }
    }
}

/// A grandchild that ignores TERM and outlives its parent, as a test binary under `cargo` does.
const GRANDCHILD: &str =
    r#"bash -c 'trap "" TERM HUP; sleep 120 & echo $! >> "$MASON_TEST_MARK/pids"; wait'"#;
/// The same in a process group of its own, as a daemon a test starts has.
const OWN_GROUP: &str = r#"bash -c 'set -m; sleep 120 & echo $! >> "$MASON_TEST_MARK/pids"; wait'"#;

#[test]
fn a_script_cut_for_time_leaves_nothing_it_started() {
    let budget: &[(&str, &str)] = &[
        ("MASON_RUN_BUDGET_S", "8"),
        ("MASON_RUN_BUDGET_MARGIN_S", "0"),
        ("MASON_RUN_BUDGET_FLOOR_S", "1"),
    ];
    for cut in [&[("MASON_EXIT_SCRIPT_LIMIT_S", "8")][..], budget] {
        for body in [GRANDCHILD, OWN_GROUP] {
            let marks = tempfile::tempdir().expect("tempdir");
            let recorded = Recorded(marks.path());
            let mut bystander = Group(
                Command::new("sleep")
                    .arg("120")
                    .process_group(0)
                    .spawn()
                    .unwrap(),
            );
            let r = Repo::new(&[("s10", body)]);
            let mut env = cut.to_vec();
            env.push(("MASON_TEST_MARK", marks.path().to_str().unwrap()));
            let (out, code) = r.run(&env);
            assert_ne!(code, 0, "{out}");
            assert_eq!(recorded.pids().len(), 1, "{out}");
            assert_eq!(recorded.alive(), [], "{body}\n{out}");
            assert!(
                bystander.0.try_wait().unwrap().is_none(),
                "a process the script did not start was ended"
            );
        }
    }
}

#[test]
fn a_script_that_ends_leaves_nothing_in_its_group() {
    let marks = tempfile::tempdir().expect("tempdir");
    let recorded = Recorded(marks.path());
    let r = Repo::new(&[("s10", r#"sleep 120 & echo $! >> "$MASON_TEST_MARK/pids""#)]);
    let (out, code) = r.run(&[("MASON_TEST_MARK", marks.path().to_str().unwrap())]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(recorded.pids().len(), 1, "{out}");
    assert_eq!(recorded.alive(), [], "{out}");
}

/// The signal goes to the runner alone, so only the runner can pass it on to the scripts.
#[test]
fn an_interrupted_run_leaves_nothing_its_scripts_started() {
    for jobs in ["1", "2"] {
        let marks = tempfile::tempdir().expect("tempdir");
        let recorded = Recorded(marks.path());
        let r = Repo::new(&[("s10", GRANDCHILD), ("s11", GRANDCHILD)]);
        let log = marks.path().join("out");
        let file = std::fs::File::create(&log).unwrap();
        let mut c = Command::new("bash");
        c.arg(runner())
            .current_dir(r.path())
            .env("MASON_BASE", &r.base)
            .env("MASON_EXIT_JOBS", jobs)
            .env("MASON_TEST_MARK", marks.path())
            .env_remove("MASON_EXIT_ONLY")
            .env_remove("MASON_EXIT_SELECTION_FILE")
            .env_remove("MASON_EXIT_SHARD")
            .env_remove("MASON_EXIT_SCRIPT_LIMIT_S")
            .env_remove("MASON_RUN_BUDGET_S")
            .env_remove("MASON_EXIT_CACHE")
            .stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .process_group(0);
        let mut child = Group(c.spawn().unwrap());
        recorded.wait_for(jobs.parse().unwrap());
        nix::sys::signal::kill(Pid::from_raw(child.0.id() as i32), Signal::SIGTERM).unwrap();
        let status = child.0.wait().unwrap();
        let out = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!status.success(), "{out}");
        assert_eq!(recorded.alive(), [], "jobs={jobs}\n{out}");
    }
}

/// scripts/run-exit-scripts.sh without timeout(1) (macOS): the limit must end a script that
/// ignores TERM, not wait for it.
#[test]
fn the_shard_runner_kills_a_script_that_ignores_term_at_its_limit() {
    let marks = tempfile::tempdir().expect("tempdir");
    let r = Repo::new(&[(
        "s10",
        r#"trap "" TERM; for _ in $(seq 40); do sleep 1; done; : > "$MASON_TEST_MARK/outlived""#,
    )]);
    let o = Command::new("bash")
        .arg(runner().with_file_name("run-exit-scripts.sh"))
        .current_dir(r.path())
        .env("MASON_EXIT_FALLBACK", "1")
        .env("MASON_EXIT_SCRIPT_LIMIT_S", "3")
        .env("MASON_TEST_MARK", marks.path())
        .env_remove("MASON_EXIT_SELECTED")
        .env_remove("MASON_EXIT_PLAN")
        .env_remove("MASON_EXIT_SHARD")
        .env_remove("MASON_EXIT_SHARDS_FOR")
        .env_remove("MASON_EXIT_DIR")
        .env_remove("MASON_CARGO_RUN_LOG")
        .output()
        .expect("the runner starts");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("FAILED: scripts/exit/s10.sh (over 3 s)"),
        "{err}"
    );
    assert!(!marks.path().join("outlived").exists(), "{err}");
}
