// SPDX-License-Identifier: GPL-3.0-or-later

//! s2662 (decision 2437): a run that was cut off is never green. Batch #1512's narrowed pick was
//! stopped at the runner's limit with one named failure, known red at the base; the verdict
//! excused that one failure and called the batch green, though most of the pick never ran.
//!
//! The suite is a fake that names `known_red` as failing and then blocks until it is killed at
//! its limit of a few seconds, as a cut-off run does. Nothing here asserts how long anything
//! took.

use crate::support;
use serde_json::json;
use std::time::Duration;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// `cut.always.integration` anywhere in the tree: name `known_red` as failing, then block.
/// `cut.once.integration`: the same, the first time only (a marker outside the tree).
/// `finish.integration`: name `known_red` as failing and exit, a run that finished.
fn check(marker: &str) -> String {
    format!(
        r#"#!/bin/sh
has() {{ [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }}
# The rerun of the failing test alone (`sh checks.sh known_red`) fails again: it is red, not flaky.
if [ -n "$1" ]; then echo "1..1"; echo "not ok 1 - $1"; exit 1; fi
if has cut.always.integration; then
  echo "1..1"; echo "not ok 1 - known_red"; exec sleep 600
fi
if has cut.once.integration && [ ! -e "{marker}" ]; then
  touch "{marker}"
  echo "1..1"; echo "not ok 1 - known_red"; exec sleep 600
fi
if has finish.integration; then
  echo "1..1"; echo "not ok 1 - known_red"; exit 1
fi
echo "1..1"
echo "ok 1 - integration"
"#
    )
}

fn world(marker: &str) -> W {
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
timeout = "4s"
"#;
    let checks = check(marker);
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

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// `known_red` is on the known-red ledger, as a test red at the base.
fn base_red(w: &W) {
    w.d.store
        .ledger_seen_red("integration", "known_red", "base", "oldbase", now_ms())
        .unwrap();
}

/// `known_red` is quarantined, with an owner and a date that has not passed.
fn quarantine(w: &W) {
    w.d.store
        .put_quarantine(
            "integration",
            "known_red",
            "owner",
            now_ms() + 86_400_000,
            "flaky",
            now_ms(),
        )
        .unwrap();
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .collect()
}

#[test]
fn a_cut_off_run_whose_only_named_failure_is_base_red_is_rerun_whole_and_lands_only_on_that() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("cut-once").to_str().unwrap());
    base_red(&w);
    let t1 = w.task("one", &[("x/cut.once.integration", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land after the rerun", 240, || {
        w.landed(t1) && w.landed(t2)
    });
    let notes = batch_notes(&w);
    // The first run was not landed on its excused failure: it was run again whole, and that
    // second run is what was green.
    assert!(
        notes
            .iter()
            .any(|n| n.contains(mason_daemon::landing::TIMED_OUT_ONCE)),
        "{notes:?}"
    );
    assert!(
        !notes.iter().any(|n| n.contains("excused")),
        "a cut-off run is not excused: {notes:?}"
    );
}

#[test]
fn a_cut_off_run_that_is_base_red_both_times_is_held_and_nobody_lands_or_is_blamed() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("unused").to_str().unwrap());
    base_red(&w);
    let t1 = w.task("one", &[("x/cut.always.integration", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the batch to be held", 240, || {
        batch_notes(&w)
            .iter()
            .any(|n| n.contains(mason_daemon::landing::TIMED_OUT_TWICE))
    });
    assert!(!w.landed(t1) && !w.landed(t2));
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    assert!(!batch_notes(&w).iter().any(|n| n.contains("excused")));
}

#[test]
fn a_cut_off_run_whose_only_named_failure_is_quarantined_is_not_green_either() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("unused").to_str().unwrap());
    quarantine(&w);
    let t1 = w.task("one", &[("x/cut.always.integration", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("the batch to be held", 240, || {
        batch_notes(&w)
            .iter()
            .any(|n| n.contains(mason_daemon::landing::TIMED_OUT_TWICE))
    });
    assert!(!w.landed(t1) && !w.landed(t2));
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    assert!(!batch_notes(&w).iter().any(|n| n.contains("excused")));
}

#[test]
fn a_run_that_finished_red_only_on_base_red_tests_is_still_excused_and_lands() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("unused").to_str().unwrap());
    base_red(&w);
    let t1 = w.task("one", &[("x/finish.integration", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land", 240, || w.landed(t1) && w.landed(t2));
    let notes = batch_notes(&w);
    assert!(
        notes.iter().any(|n| n.contains("excused")),
        "the finished run is excused as before: {notes:?}"
    );
    assert!(
        !notes
            .iter()
            .any(|n| n.contains(mason_daemon::landing::TIMED_OUT_ONCE)),
        "{notes:?}"
    );
}
