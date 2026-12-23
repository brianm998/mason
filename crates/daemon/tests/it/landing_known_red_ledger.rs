// SPDX-License-Identifier: GPL-3.0-or-later

//! s3606 (#3566): a test the known-red ledger holds never makes a landing batch red, and the
//! batch's red-test report says it was excused. Batches #2100 and #2101 reported a quarantined
//! test as `unresolved` and hunted for its cause.
//!
//! The suite is a fake: a marker file in a member's tree says which tests fail. Nothing here
//! asserts how long anything took.

use crate::support;
use mason_testing::verdict::{classify, Inputs, RedClass};
use serde_json::{json, Value};
use std::time::Duration;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// `finish.integration`: `known_red` fails and the run finishes. `both.integration`: `known_red`
/// and `ledger_red` fail and the run finishes. `cut.once.integration`: `known_red` fails and the
/// run blocks until it is killed, the first time only (a marker outside the tree).
fn check(marker: &str) -> String {
    format!(
        r#"#!/bin/sh
has() {{ [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }}
# The rerun of failing tests alone (`sh checks.sh a b`): they fail again.
if [ -n "$1" ]; then
  echo "1..$#"; i=0
  for t in "$@"; do i=$((i+1)); echo "not ok $i - $t"; done
  exit 1
fi
if has cut.once.integration && [ ! -e "{marker}" ]; then
  touch "{marker}"
  echo "1..1"; echo "not ok 1 - known_red"; exec sleep 600
fi
if has both.integration; then
  echo "1..2"; echo "not ok 1 - known_red"; echo "not ok 2 - ledger_red"; exit 1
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

/// `test` is quarantined as a repeat flake, as auto-quarantine writes it.
fn flaky(w: &W, test: &str, reason: &str) {
    let now = now_ms();
    w.d.store
        .put_flaky_quarantine(
            "integration",
            test,
            "mason",
            now + 86_400_000,
            reason,
            "",
            now,
        )
        .unwrap();
}

/// `test` is on the base-red ledger under `suite`.
fn ledgered(w: &W, suite: &str, test: &str) {
    w.d.store
        .ledger_seen_red(suite, test, "base", "oldbase", now_ms())
        .unwrap();
}

/// Two tasks, the first carrying `marker`: both land in one batch.
fn land_two(w: &W, marker: &str) {
    let path = format!("x/{marker}");
    let t1 = w.task("one", &[(path.as_str(), "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for("both to land", 240, || w.landed(t1) && w.landed(t2));
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .collect()
}

/// `(name, outcome)` of every red test the batches reported.
fn reported(w: &W) -> Vec<(String, String)> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .into_iter()
        .flat_map(|b| w.d.store.batch_red_tests(b.id).unwrap())
        .map(|row| {
            let v: Value = serde_json::from_str(&row).unwrap();
            let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
            (s("name"), s("outcome"))
        })
        .collect()
}

fn excused(name: &str) -> (String, String) {
    (name.to_string(), "excused".to_string())
}

/// #2100's `cargo-workspace` judgment as recorded: one failing test, quarantined, in a run that
/// was not timed out, stalled or cut. It is excused there; cut, the run stays red with the test
/// set aside, and only the report called it `unresolved`.
#[test]
fn the_recorded_cargo_judgment_of_batch_2100_excuses_the_quarantined_test() {
    let failing = vec!["auto_retry::a_failure_about_the_code_is_never_retried".to_string()];
    let judge = |finished| {
        classify(&Inputs {
            failing: &failing,
            output: "",
            signatures: &[],
            rerun_failing: Some(&failing),
            baseline_failing: None,
            failing_errors: &[],
            quarantined: &failing,
            own_selected: &[],
            finished,
        })
    };
    assert_eq!(
        judge(true),
        RedClass::Quarantined {
            tests: failing.clone()
        }
    );
    assert_eq!(
        judge(false),
        RedClass::Product {
            tests: vec![],
            excused: failing.clone(),
            flaky: vec![],
            changed: vec![],
        }
    );
}

#[test]
fn a_quarantined_flaky_test_does_not_make_a_batch_red() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("unused").to_str().unwrap());
    flaky(&w, "known_red", "repeat flake");
    land_two(&w, "finish.integration");
    assert!(
        reported(&w).contains(&excused("known_red")),
        "{:?}",
        reported(&w)
    );
}

#[test]
fn a_test_on_probation_that_fails_is_excused_with_its_fix_task() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("unused").to_str().unwrap());
    flaky(&w, "known_red", "task #7 [probation 3/20]");
    land_two(&w, "finish.integration");
    assert!(
        reported(&w).contains(&excused("known_red")),
        "{:?}",
        reported(&w)
    );
    let notes = batch_notes(&w);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("known red fixes: known_red (task #7 [probation 3/20])")),
        "{notes:?}"
    );
}

#[test]
fn a_base_ledger_entry_excuses_the_plain_suite_name() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("unused").to_str().unwrap());
    // Recorded by a ledger re-run; the batch's own base reading is green (the marker is the
    // member's), so only the ledger can excuse it.
    ledgered(&w, "integration~ledger", "known_red");
    land_two(&w, "finish.integration");
    assert!(
        reported(&w).contains(&excused("known_red")),
        "{:?}",
        reported(&w)
    );
}

#[test]
fn a_cut_run_naming_only_a_known_test_is_red_only_for_what_it_did_not_reach() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("cut-once").to_str().unwrap());
    flaky(&w, "known_red", "repeat flake");
    land_two(&w, "cut.once.integration");
    // The cut run was not green: the batch ran it again. The test it named was not blamed.
    let notes = batch_notes(&w);
    assert!(
        notes
            .iter()
            .any(|n| n.contains(mason_daemon::landing::TIMED_OUT_ONCE)),
        "{notes:?}"
    );
    let reds = reported(&w);
    assert_eq!(reds, vec![excused("known_red")]);
}

#[test]
fn a_batch_red_only_on_known_tests_lands() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path().join("unused").to_str().unwrap());
    flaky(&w, "known_red", "repeat flake");
    ledgered(&w, "integration~ledger", "ledger_red");
    land_two(&w, "both.integration");
    let reds = reported(&w);
    assert!(
        reds.contains(&excused("known_red")) && reds.contains(&excused("ledger_red")),
        "{reds:?}"
    );
    let notes = batch_notes(&w);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("excused, quarantined: known_red")),
        "the quarantined test is still named beside the base-red one: {notes:?}"
    );
}
