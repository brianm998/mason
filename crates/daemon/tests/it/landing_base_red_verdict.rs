// SPDX-License-Identifier: GPL-3.0-or-later

//! Batch #1601 (2026-12-15): the ladder wrote a base red, and froze landing, for a lint red that
//! the base alone did not show. A base red needs a finished run of the failing suite on the base
//! alone that is red with the same failure; otherwise the red is the batch's.

use crate::support;
use mason_core::TaskId;
use mason_daemon::landing::{base_proof, BaseRun, RedShape};
use std::collections::{BTreeMap, BTreeSet};
use support::lw::*;
use support::*;

/// A batch that forms when it holds exactly `size` tasks, with a lint tier.
fn tiers(size: usize) -> String {
    format!(
        "window = \"60s\"\nmax_size = {size}\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
    )
}

/// The project's lint suite as MASON's own was: judged by a pass pattern that a clean run, which
/// prints `lint clean`, never matches. (The pattern cannot be `^$`: a definition whose
/// `pass_regex` matches a blank line is invalid, so no task could be pinned to it.) The landing lint tier judges by exit status;
/// run again as a suite, a clean lint read "proved nothing" and was red.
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

[suite.alpha]
command = "sh checks.sh alpha"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lint]
command = "sh lintcheck.sh"
parser = "regex"
pass_regex = '^lint passed$'
fail_regex = '^error'
min_tests = 1
level = "landing"
"#;

/// The lint command. Red, naming its first error, in this order: a tree with `base.red` (the
/// base's own red, whatever a member adds); a member's `x/bad/http.rs` (a module found twice);
/// `x/one.red`, `x/two.red`; and, where `base.alone` is in the tree, a tree with no `x/` at all
/// (the base with no member): another error of the base's.
const LINT: &str = r#"#!/bin/sh
has() { [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }
if has base.red; then echo "error: the base is red"; exit 1; fi
if has http.rs; then echo "error: file for module found at both x/bad/http.rs and x/bad/http/mod.rs"; exit 1; fi
if has one.red; then echo "error: one is red"; exit 1; fi
if has two.red; then echo "error: two is red"; exit 1; fi
if has base.alone && [ ! -d x ]; then echo "error: the base alone is red another way"; exit 1; fi
echo "lint clean"
"#;

fn project(size: usize, base: &[(&str, &str)]) -> W {
    let mut files: Vec<(&str, &str)> =
        vec![(".mason/mason.toml", DEFINITION), ("lintcheck.sh", LINT)];
    files.extend_from_slice(base);
    world(&tiers(size), &files)
}

fn notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 20)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

/// What a stuck wait shows: the batches' notes and splits, and each task's runs and logs.
fn stuck(w: &W, tasks: &[TaskId]) -> String {
    let mut out = format!("notes: {:#?}\n", notes(w));
    for b in w.d.store.batches(Some("scratch"), 20).unwrap() {
        out.push_str(&format!(
            "batch {} phase {:?}: {:?}\n",
            b.id,
            b.phase,
            w.d.store.batch_splits(b.id).unwrap()
        ));
    }
    for t in tasks {
        out.push_str(&describe_task(&w.d, *t));
        out.push('\n');
    }
    out
}

#[test]
fn a_member_red_with_the_base_alone_green_blames_the_member_and_freezes_nothing() {
    // #1601: the lint named a file of one member; that member was red alone, and the base alone
    // was green. The base was read red (its lint ran again as a suite) and landing froze.
    let w = project(3, &[]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let bad = w.task(
        "bad",
        &[("x/bad/http.rs", "mod http;"), ("x/bad/http/mod.rs", "")],
    );
    let t3 = w.task("three", &[("x/three.txt", "3")]);
    wait_for_reporting(
        "the innocent two to land",
        240,
        || w.landed(t1) && w.landed(t3),
        || stuck(&w, &[t1, bad, t3]),
    );
    wait_for("the member to go back", 60, || w.sent_back(bad).is_some());
    assert!(w.sent_back(bad).unwrap().contains("lint"));
    assert!(w.sent_back(t1).is_none() && w.sent_back(t3).is_none());
    assert!(!w.on_main("x/bad/http.rs") && w.on_main("x/one.txt"));
    assert!(w.d.store.freezes().unwrap().is_empty());
    assert!(
        !notes(&w).iter().any(|n| n.contains("the base's own")),
        "{:?}",
        notes(&w)
    );
}

#[test]
fn a_true_base_red_still_freezes_with_the_run_and_the_error_in_the_reason() {
    std::env::set_var("MASON_TEST_MIN_WAIT_S", "100"); // TMPDIAG
    // Every member is red alone and the base alone is red with the same error.
    let w = project(2, &[("base.red", "1")]);
    let t1 = w.task("one", &[("x/one.txt", "1")]);
    let t2 = w.task("two", &[("x/two.txt", "2")]);
    wait_for_reporting(
        "the freeze",
        240,
        || !w.d.store.freezes().unwrap().is_empty(),
        || stuck(&w, &[t1, t2]),
    );
    let f = w.d.store.freezes().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert!(f[0].reason.contains("evidence: run b"), "{}", f[0].reason);
    assert!(
        f[0].reason.contains("the same first error"),
        "{}",
        f[0].reason
    );
    assert!(
        f[0].reason.contains("error: the base is red"),
        "{}",
        f[0].reason
    );
    // #3020: the red is the base's own, so the members are not blamed and the batch lands.
    assert!(w.sent_back(t1).is_none() && w.sent_back(t2).is_none());
    wait_for_reporting(
        "both to land",
        240,
        || w.landed(t1) && w.landed(t2),
        || stuck(&w, &[t1, t2]),
    );
    assert!(w.landed(t1) && w.landed(t2), "{}", stuck(&w, &[t1, t2]));
    assert!(w.on_main("x/one.txt") && w.on_main("x/two.txt"));
    wait_for("the batch note", 30, || {
        notes(&w)
            .iter()
            .any(|n| n.contains("the base's own") && n.contains("evidence: run b"))
    });
}

#[test]
fn the_base_red_another_way_than_the_batch_is_not_frozen_and_the_batchs_red_goes_back() {
    // Each member is red with an error of its own; the base alone is red with a third. The base's
    // is not the batch's red: nothing is frozen, and the members that reproduce the batch's go
    // back (the other, red alone after, goes back with its own).
    let w = project(2, &[("base.alone", "1")]);
    let one = w.task("one", &[("x/one.red", "1")]);
    let two = w.task("two", &[("x/two.red", "2")]);
    wait_for_reporting(
        "both to go back",
        240,
        || w.sent_back(one).is_some() && w.sent_back(two).is_some(),
        || stuck(&w, &[one, two]),
    );
    assert!(w.d.store.freezes().unwrap().is_empty());
    assert!(!w.landed(one) && !w.landed(two));
    // The search did reach the base alone, red another way: that is no base red.
    let id = w.d.store.batches(Some("scratch"), 20).unwrap()[0].id;
    let splits = w.d.store.batch_splits(id).unwrap();
    assert!(
        splits.iter().any(|r| r.tasks.is_empty() && r.red),
        "the search never ran the base alone: {splits:?}"
    );
    for t in [one, two] {
        assert!(w.sent_back(t).unwrap().contains("lint"));
    }
    assert!(!notes(&w).iter().any(|n| n.contains("the base's own")));
}

fn red_lint(error: &str) -> RedShape {
    RedShape {
        failed: BTreeSet::from(["lint".to_string()]),
        failing: BTreeMap::new(),
        errors: BTreeMap::from([("lint".to_string(), error.to_string())]),
    }
}

fn base_run(red: RedShape, green: bool, finished: bool) -> BaseRun {
    BaseRun {
        subset: vec![],
        prefix: "b1601-r1-bis2".into(),
        run_ids: vec!["49607536258".into()],
        cached: false,
        green,
        finished,
        red,
    }
}

#[test]
fn a_base_alone_run_that_did_not_finish_is_no_base_red() {
    // The lint tier cannot hold a run open on the test machine, so the verdict is asked directly:
    // a run cut off (or none at all) proves nothing, and nothing is frozen on it.
    let batch =
        red_lint("error: file for module found at both x/bad/http.rs and x/bad/http/mod.rs");
    let cut = base_run(batch.clone(), false, false);
    let why = base_proof(&batch, &[cut]).unwrap_err();
    assert!(why.contains("did not finish"), "{why}");
    assert!(base_proof(&batch, &[]).unwrap_err().contains("no run"));
    // The same red, finished, is the evidence; green is not.
    assert!(base_proof(&batch, &[base_run(batch.clone(), false, true)]).is_ok());
    let green = base_run(RedShape::default(), true, true);
    assert!(base_proof(&batch, &[green]).unwrap_err().contains("green"));
}
