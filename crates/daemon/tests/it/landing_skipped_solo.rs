// SPDX-License-Identifier: GPL-3.0-or-later

//! #3373: under `verify = "after"` the solo lane takes a task whose test step the owner skipped
//! (it has no test result to go stale, so a moved base does not matter) and the post-land run owes
//! and pays its skipped suites. The lane also runs under a base-red freeze for a task the freeze
//! does not hold. A tested task whose files the base moved still goes the batch path.
//!
//! Real git, real suites, the real coordinator, as in `landing_verify_after.rs`; no timing is
//! asserted.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

fn toml() -> String {
    "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
        .to_string()
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .collect()
}

fn alone(w: &W) -> usize {
    batch_notes(w)
        .iter()
        .filter(|n| n.contains(mason_daemon::landing::LANDED_ALONE))
        .count()
}

fn skip_test_step(w: &W, t: TaskId) -> u64 {
    w.d.store
        .add_debt(t.0, "scratch", "step:test", "skipped", "brian", false, 0)
        .unwrap()
}

/// What a wait that gave up says: the batch notes, each task, and the open debts.
fn stuck(w: &W, tasks: &[TaskId]) -> String {
    let mut out = format!("notes: {:#?}\n", batch_notes(w));
    for t in tasks {
        out.push_str(&describe_task(&w.d, *t));
        out.push('\n');
    }
    out.push_str(&format!(
        "debts: {:?}\n",
        w.d.store.debts(None, true).unwrap()
    ));
    out
}

/// A twenty-line file at `a/x.txt` on the base, and its text with line `n` set to `v`.
fn long_file(w: &W) {
    w.s.push_files(&[("a/x.txt", &base_text(None))], "a long file");
}

fn base_text(change: Option<(usize, &str)>) -> String {
    (1..=20)
        .map(|i| match change {
            Some((n, v)) if n == i => format!("{v}\n"),
            _ => format!("line {i}\n"),
        })
        .collect()
}

fn open_debt(w: &W, id: u64) -> bool {
    w.d.store
        .debts(None, true)
        .unwrap()
        .iter()
        .any(|r| r.id == id)
}

#[test]
fn a_skipped_task_lands_alone_though_the_base_moved_in_its_file_and_its_debt_is_paid_after() {
    let w = world_built(&toml(), &[]);
    long_file(&w);
    let mut debt = 0;
    let t = w.task_with(
        "skipped",
        &[("a/x.txt", &base_text(Some((1, "task"))))],
        |w, t| {
            debt = skip_test_step(w, t);
            // The base moves in the file the task changes (a far line: it merges) before the task
            // is queued.
            w.s.push_files(&[("a/x.txt", &base_text(Some((20, "base"))))], "base moves");
        },
    );
    wait_for_reporting("it to land", 120, || w.landed(t), || stuck(&w, &[t]));
    assert_eq!(alone(&w), 1, "{:?}", batch_notes(&w));
    // The post-land run owes the skipped test step's suites and pays the debt when green.
    wait_for_reporting(
        "the debt to be paid",
        120,
        || !open_debt(&w, debt),
        || stuck(&w, &[t]),
    );
}

#[test]
fn a_tested_task_whose_file_the_base_moved_still_goes_the_batch_path() {
    let w = world_built(&toml(), &[]);
    long_file(&w);
    let t = w.task_with(
        "tested",
        &[("a/x.txt", &base_text(Some((1, "task"))))],
        |w, _| {
            w.s.push_files(&[("a/x.txt", &base_text(Some((20, "base"))))], "base moves");
        },
    );
    wait_for_reporting(
        "it to be sent back or to land",
        120,
        || w.landed(t) || w.sent_back(t).is_some(),
        || stuck(&w, &[t]),
    );
    assert_eq!(alone(&w), 0, "{:?}", batch_notes(&w));
}

const DEFINITION: &str = r#"schema = 1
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

[impact]
"a/**" = ["first"]
"x/**" = ["second"]

[suite.first]
command = "sh checks.sh first"
parser = "tap"
min_tests = 1
level = "unit"

[suite.second]
command = "sh checks.sh second"
parser = "tap"
min_tests = 1
level = "unit"
"#;

const CHECKS: &str = "#!/bin/sh\necho 1..1\necho \"ok 1 - $1\"\n";

const FROZEN_TIER: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 1\nverify = \"after\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"first\", \"second\"]\n";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A world whose base is red on one test of suite `first`, with a base-red freeze held for a
/// fix task that is not one of the tasks filed here.
fn frozen_world() -> W {
    let w = world(
        FROZEN_TIER,
        &[(".mason/mason.toml", DEFINITION), ("checks.sh", CHECKS)],
    );
    let now = now_ms();
    w.d.store
        .put_partial_baseline(
            "tip",
            "first",
            &["red_test".into()],
            &["red_test".into()],
            now,
        )
        .unwrap();
    w.d.store
        .set_base_red_freeze("scratch", "red_test fails on the base", Some(999_999), now)
        .unwrap();
    w
}

#[test]
fn a_task_the_freeze_does_not_hold_lands_alone_and_one_it_holds_does_not() {
    let w = frozen_world();
    let held = w.task("reaches the red", &[("a/c.txt", "1")]);
    let clear = w.task("clear of the red", &[("x/c.txt", "1")]);
    wait_for_reporting(
        "the clear task to land",
        120,
        || w.landed(clear),
        || stuck(&w, &[held, clear]),
    );
    assert_eq!(alone(&w), 1, "{:?}", batch_notes(&w));
    assert!(!w.landed(held), "the frozen task must wait for the fix");
    assert_eq!(w.d.store.freezes().unwrap().len(), 1, "the freeze stays");
}
