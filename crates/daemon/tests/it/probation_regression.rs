// SPDX-License-Identifier: GPL-3.0-or-later

//! s3748 (#3571): a quarantined test on probation that fails on the rerun and at a base holding
//! its fix is red at the base, gets one task naming the fix, and the batch of a task filed for a
//! test is not excused for it.
//!
//! The suite is a fake: `broken` anywhere in a tree makes `known_red` fail; a marker outside the
//! trees makes it fail once only.

use crate::support;
use mason_core::*;
use mason_daemon::autoquarantine::probation_of;
use mason_landing::git;
use serde_json::json;
use std::time::Duration;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

const FIX: u64 = 700;

pub(crate) fn world(once: &str) -> W {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let definition = r#"schema = 1
start = "develop"

[step.develop]
type = "agent"
category = "developing"
next = "land"

[step.land]
type = "landing"
category = "landing"
on_red = "develop"
max_rounds = 3

[suite.integration]
command = "sh checks.sh"
rerun = "sh checks.sh {tests}"
parser = "tap"
min_tests = 1
level = "unit"
"#;
    let checks = format!(
        r#"#!/bin/sh
red=
[ -n "$(find . -name broken -not -path "./.git/*")" ] && red=1
if [ -n "$(find . -name once -not -path "./.git/*")" ] && [ ! -e "{once}" ]; then
  touch "{once}"; red=1
fi
echo "1..1"
if [ -n "$red" ]; then echo "not ok 1 - known_red"; exit 1; fi
echo "ok 1 - known_red"
"#
    );
    s.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", TOML),
            ("checks.sh", &checks),
            ("shared.txt", "base\n"),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s, d }
}

/// The fix task's merge, on the base: it adds `file` there. Returns the merge commit.
pub(crate) fn fix_merged(w: &W, file: &str) -> String {
    let branch = format!("mason/scratch/t{FIX}");
    let repo = &w.s.repo;
    let tree = w.s.root.path().join("fix-merge");
    let at = tree.to_str().unwrap();
    sh(repo, &["fetch", "-q", "origin"]);
    sh(
        repo,
        &["worktree", "add", "-q", "-b", &branch, at, "origin/main"],
    );
    std::fs::write(tree.join(file), "1").unwrap();
    sh(&tree, &["add", "-A"]);
    sh(&tree, &["commit", "-q", "-m", "the fix"]);
    sh(&tree, &["checkout", "-q", "--detach", "origin/main"]);
    let subject = format!("Merge branch '{branch}'");
    sh(&tree, &["merge", "-q", "--no-ff", "-m", &subject, &branch]);
    sh(&tree, &["push", "-q", "origin", "HEAD:main"]);
    let merge = git::rev_parse(&tree, "HEAD").unwrap();
    sh(repo, &["worktree", "remove", "--force", at]);
    sh(repo, &["fetch", "-q", "origin"]);
    merge
}

fn now_ms() -> u64 {
    mason_daemon::daemon::now_ms()
}

pub(crate) fn quarantine(w: &W, reason: &str) {
    let now = now_ms();
    w.d.store
        .put_flaky_quarantine(
            "integration",
            "known_red",
            "mason",
            now + 86_400_000,
            reason,
            "",
            now,
        )
        .unwrap();
}

fn on_probation(w: &W) {
    quarantine(
        w,
        &format!("auto: flaky in 3 tasks since 2026-12-01; task #{FIX} [probation 0/20]"),
    );
}

fn reason(w: &W) -> String {
    w.d.store
        .quarantined(now_ms())
        .unwrap()
        .into_iter()
        .find(|q| q.1 == "known_red")
        .expect("still quarantined")
        .4
}

pub(crate) fn base_entries(w: &W) -> Vec<mason_store::LedgerRow> {
    w.d.store
        .ledger()
        .unwrap()
        .into_iter()
        .filter(|r| r.source == "base")
        .collect()
}

fn filed(w: &W) -> Vec<Task> {
    w.d.world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.contains("after the fix in #"))
        .cloned()
        .collect()
}

pub(crate) fn land(w: &W, name: &str, path: &str) {
    let t = w.task(name, &[(path, "1")]);
    wait_for("the task to land", 240, || w.landed(t));
}

#[test]
fn a_probation_test_that_reproduces_becomes_a_base_red() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("once").to_str().unwrap());
    let merge = fix_merged(&w, "broken");
    on_probation(&w);
    land(&w, "one", "x/one.txt");
    let rows = base_entries(&w);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].suite, "integration~ledger");
    assert_eq!(rows[0].test, "known_red");
    assert_eq!(rows[0].first_base, merge);
}

#[test]
fn it_files_one_task_naming_the_fix_that_did_not_hold() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("once").to_str().unwrap());
    let merge = fix_merged(&w, "broken");
    on_probation(&w);
    land(&w, "one", "x/one.txt");
    land(&w, "two", "x/two.txt");
    let tasks = filed(&w);
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let task = &tasks[0];
    assert_eq!(
        task.title,
        format!(
            "known_red fails on {} after the fix in #{FIX}",
            &merge[..10]
        )
    );
    assert!(
        task.body.contains(&merge) && task.body.contains("did not hold"),
        "{}",
        task.body
    );
    assert_eq!(task.priority, Priority::Urgent);
    let r = reason(&w);
    assert!(r.ends_with(&format!("; task #{}", task.id.0)), "{r}");
    assert_eq!(probation_of(&r), None, "counts from 0 when it lands: {r}");
    assert_eq!(base_entries(&w)[0].fix_task, Some(task.id.0));
}

#[test]
fn a_probation_flake_that_passes_on_rerun_is_handled_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let once = dir.path().join("once");
    let w = world(once.to_str().unwrap());
    fix_merged(&w, "once");
    on_probation(&w);
    let before = reason(&w);
    land(&w, "one", "x/one.txt");
    assert!(once.exists(), "the test failed once");
    assert!(base_entries(&w).is_empty(), "{:?}", base_entries(&w));
    assert!(filed(&w).is_empty());
    assert_eq!(reason(&w), before);
}

#[test]
fn the_fix_tasks_own_batch_is_not_excused_for_its_test() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("once").to_str().unwrap());
    let t = w.task_with("fix", &[("x/broken", "1")], |w, t| {
        quarantine(
            w,
            &format!("auto: flaky in 3 tasks since 2026-12-01; task #{}", t.0),
        );
    });
    wait_for("the fix task to be sent back", 240, || {
        w.sent_back(t).is_some()
    });
    assert!(!w.landed(t));
}
