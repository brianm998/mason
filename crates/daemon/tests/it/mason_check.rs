// SPDX-License-Identifier: GPL-3.0-or-later

//! #2203: `mason check [--explain]` in a project's worktree. `--explain` lists the suites the
//! test step's own selection picks for the worktree's diff, with the reason, and runs nothing; a
//! run exits non-zero and names a red suite. No assertion here is about time.

use crate::support;
use mason_testing::When;
use serde_json::Value;
use std::time::Duration;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["fast", "bad", "other", "late"]
on_red = "develop"
max_rounds = 1
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.fast]
command = "echo RAN-FAST; printf '1..1\\nok 1 fast_one\\n'"
parser = "tap"
min_tests = 1
level = "unit"

[suite.bad]
command = "echo RAN-BAD; printf '1..2\\nok 1 fine\\nnot ok 2 broken_case\\n'; exit 1"
parser = "tap"
min_tests = 1
level = "unit"

[suite.other]
command = "echo RAN-OTHER; printf '1..1\\nok 1 other_one\\n'"
parser = "tap"
min_tests = 1
level = "unit"

[suite.late]
command = "echo RAN-LATE; printf '1..1\\nok 1 late_one\\n'"
parser = "tap"
min_tests = 1
level = "nightly"

[binding.unit]
when = ["development", "test_step"]

[impact]
"src/**" = ["fast", "late"]
"bad/**" = ["bad"]
"other/**" = ["other"]
"#;

/// A project with `DEF` on its base, the owner's checkout up to date with it, and a daemon.
fn setup() -> (Scratch, Masond) {
    let s = Scratch::new("false", serde_json::json!({}));
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("src/a.txt", "a\n"),
            ("bad/b.txt", "b\n"),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    sh(&s.repo, &["reset", "-q", "--hard", "origin/main"]);
    let mut m = s.masond(&[], &[]);
    s.wait_daemon(&mut m);
    (s, m)
}

fn check(s: &Scratch, args: &[&str]) -> std::process::Output {
    let dir = s.repo.display().to_string();
    let mut all = vec!["check", "--dir", dir.as_str()];
    all.extend_from_slice(args);
    s.mason_within(&all, Duration::from_secs(600))
        .unwrap_or_else(|e| panic!("{e}"))
}

fn selected(v: &Value) -> Vec<String> {
    v["suites"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["selected"].as_bool() == Some(true))
        .map(|s| s["suite"].as_str().unwrap_or("").to_string())
        .collect()
}

/// What the test step selects for `paths`, by the same definition.
fn test_step_selects(paths: &[String]) -> Vec<String> {
    let def = mason_definition::parse(DEF).expect("definition parses");
    let step = def
        .steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)
        .unwrap();
    mason_daemon::suites::plan_for(&def, step, Some(paths.to_vec()), When::TestStep)
        .into_iter()
        .filter(|s| s.selected)
        .map(|s| s.suite.name)
        .collect()
}

#[test]
fn explain_lists_what_the_test_step_selects_for_the_diff_and_runs_nothing() {
    let (s, _m) = setup();
    // An uncommitted edit is part of the diff, as it is for a task's check.
    std::fs::write(s.repo.join("src/a.txt"), "changed\n").unwrap();
    let o = check(&s, &["--explain", "--json"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        o.status.success(),
        "{out}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!(v["paths_from"], "diff", "{v:#}");
    let paths: Vec<String> = v["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_string())
        .collect();
    assert_eq!(paths, vec!["src/a.txt".to_string()], "{v:#}");
    assert_eq!(selected(&v), test_step_selects(&paths), "{v:#}");
    assert_eq!(selected(&v), vec!["fast".to_string()], "{v:#}");
    let fast = &v["suites"][0];
    assert_eq!(fast["reason"], "path", "{v:#}");
    assert_eq!(fast["paths"][0]["glob"], "src/**", "{v:#}");
    let late = v["suites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["suite"] == "late")
        .unwrap();
    assert_eq!(late["reason"], "not-bound", "{v:#}");

    // `--paths` in place of the diff, and the same agreement for a path no glob names.
    for p in ["bad/x.txt", "README"] {
        let o = check(&s, &["--explain", "--json", "--paths", p]);
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["paths_from"], "--paths");
        assert_eq!(
            selected(&v),
            test_step_selects(&[p.to_string()]),
            "{p}: {v:#}"
        );
    }

    // Nothing ran: no suite's output is in any check log.
    let logs = s.data_dir.join("checks");
    assert!(
        !logs.exists(),
        "--explain ran something: {}",
        logs.display()
    );
}

#[test]
fn a_run_with_a_red_suite_exits_non_zero_and_names_it() {
    let (s, _m) = setup();
    let o = check(&s, &["--paths", "bad/b.txt", "src/a.txt"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        !o.status.success(),
        "a red suite must fail the command: {out}"
    );
    assert!(out.contains("Not green: bad (red: broken_case)"), "{out}");
    assert!(out.contains("fast: green"), "{out}");

    let o = check(&s, &["--paths", "src/a.txt", "--json"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success(), "{out}");
    let v: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!(v["passed"], true, "{v:#}");
    assert_eq!(v["verdicts"][0]["suite"], "fast", "{v:#}");
    assert_eq!(v["verdicts"][0]["verdict"], "green", "{v:#}");
    assert!(
        v["verdicts"][0]["proof"]
            .as_str()
            .unwrap_or("")
            .contains("fast_one"),
        "{v:#}"
    );
}
