// SPDX-License-Identifier: GPL-3.0-or-later

//! #3022: a red batch in its ladder or split leaves the line, so the next batch forms on the
//! current base from the other waiting tasks. Real git, real suites, the real coordinator; no
//! timing is asserted.

use crate::support;
use mason_core::TaskId;
use support::lw::*;
use support::*;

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
"crates/**" = ["cargo-workspace"]
"x/**" = ["cargo-workspace"]

[suite.cargo-workspace]
command = "sh checks.sh cargo-workspace"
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

const LINT: &str = r#"#!/bin/sh
if [ -n "$(find . -name bad.red -not -path "./.git/*")" ]; then echo "error: bad is red"; exit 1; fi
echo "lint clean"
"#;

const TOML: &str = "window = \"60s\"\nmax_size = 2\nparallel = 1\n\
    [[tier]]\nname = \"batch\"\nsuites = [\"cargo-workspace\"]\n\
    [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

fn project() -> W {
    world(
        TOML,
        &[(".mason/mason.toml", DEFINITION), ("lintcheck.sh", LINT)],
    )
}

fn stuck(w: &W, tasks: &[TaskId]) -> String {
    let mut out = String::new();
    for b in w.d.store.batches(Some("scratch"), 20).unwrap() {
        out.push_str(&format!(
            "batch {} {:?} {:?}: {}\n",
            b.id, b.phase, b.tasks, b.note
        ));
    }
    for t in tasks {
        out.push_str(&describe_task(&w.d, *t));
        out.push('\n');
    }
    out
}

#[test]
fn a_new_batch_forms_and_lands_while_a_red_batch_is_split() {
    let w = project();
    let good = w.task("good", &[("x/good.txt", "1")]);
    let bad = w.task("bad", &[("x/bad.red", "1")]);
    let later = w.task("later", &[("x/later.txt", "3")]);
    let next = w.task("next", &[("x/next.txt", "4")]);
    wait_for_reporting(
        "the later pair to land",
        300,
        || w.landed(later) && w.landed(next),
        || stuck(&w, &[good, bad, later, next]),
    );
    wait_for("the bad member to go back", 120, || {
        w.sent_back(bad).is_some()
    });
    let rows = w.d.store.batches(Some("scratch"), 20).unwrap();
    let holds = |t: TaskId| {
        rows.iter()
            .filter(|b| b.tasks.split(',').any(|x| x.trim() == t.0.to_string()))
            .map(|b| b.id)
            .collect::<Vec<_>>()
    };
    assert!(
        holds(later).iter().all(|b| !holds(bad).contains(b)),
        "the batch that formed meanwhile never holds a member of the red one: {rows:?}"
    );
    assert!(!w.on_main("x/bad.red"));
}

#[test]
fn the_red_batchs_green_half_folds_onto_what_landed_meanwhile() {
    let w = project();
    let good = w.task("good", &[("x/good.txt", "1")]);
    let bad = w.task("bad", &[("x/bad.red", "1")]);
    let later = w.task("later", &[("x/later.txt", "3")]);
    let next = w.task("next", &[("x/next.txt", "4")]);
    wait_for_reporting(
        "every green task to land",
        360,
        || w.landed(good) && w.landed(later) && w.landed(next),
        || stuck(&w, &[good, bad, later, next]),
    );
    assert!(w.on_main("x/good.txt") && w.on_main("x/later.txt") && w.on_main("x/next.txt"));
    assert!(!w.on_main("x/bad.red"));
}

#[test]
fn under_a_freeze_no_batch_forms_beside_a_red_one() {
    let w = project();
    w.d.store
        .set_freeze("scratch", "test freeze", Some(9999), 1)
        .unwrap();
    let a = w.task("a", &[("x/a.txt", "1")]);
    let b = w.task("b", &[("x/bad.red", "1")]);
    assert!(!w.landed(a) && !w.landed(b));
    assert!(
        w.d.store.batches(Some("scratch"), 10).unwrap().is_empty(),
        "no batch forms under a freeze"
    );
}
