// SPDX-License-Identifier: GPL-3.0-or-later

//! Landing reads the merged `.mason/mason.toml` before it lands (task 3099). Two branches that
//! each add the same key to one suite table parse alone and not together; the batch is refused
//! before any suite runs, names both tasks and the parser's line, and pushes nothing. A branch
//! whose own definition is invalid goes back at submit. A valid change lands. The check runs
//! under a testing pause too. No timing is asserted.

use crate::support;
use mason_core::TaskId;
use mason_daemon::testing_pause;
use support::lw::*;
use support::*;

const LANDING: &str = "mode = \"direct\"\nwindow = \"15s\"\nmax_size = 2\n";

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
uses = { compile = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"
max_rounds = 3
on_red = "develop"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

/// A batch of one, formed at once.
const SOLO: &str = "mode = \"direct\"\nwindow = \"0s\"\n";

const CHECKS: &str = "#!/bin/sh\necho 1..1\necho 'ok 1 - checks'\n";

/// `DEF` with `github_only = true` after the line `after` (own lines apart, so git merges two
/// such edits without a conflict).
fn with_key(after: &str) -> String {
    DEF.replace(after, &format!("{after}\ngithub_only = true"))
}

fn base() -> W {
    world_with(
        LANDING,
        // Without it a change to `.mason/**` waits for the owner (task 2396), before landing.
        &|_| "protect_minimal = false\n".to_string(),
        &[(".mason/mason.toml", DEF), ("checks.sh", CHECKS)],
    )
}

/// A world that forms a batch of one at once, for the tests that file a single task.
fn solo() -> W {
    world_with(
        SOLO,
        &|_| "protect_minimal = false\n".to_string(),
        &[("checks.sh", CHECKS)],
    )
}

/// What the world knows when a wait times out: each task's state and the batches.
fn report(w: &W, tasks: &[TaskId]) -> String {
    let states: Vec<String> = tasks
        .iter()
        .map(|t| format!("#{}: {:?}", t.0, state_of(&w.d, *t)))
        .collect();
    format!(
        "{} batches {:?}",
        states.join(", "),
        w.d.store.batches(Some("scratch"), 10)
    )
}

#[test]
fn two_branches_that_each_add_the_same_key_are_refused_as_a_batch_and_name_both() {
    let w = base();
    let before = sh(&w.s.origin, &["rev-parse", "main"]);
    let a_def = with_key("command = \"sh checks.sh\"");
    let b_def = with_key("level = \"unit\"");
    let a = w.task("adds the key at the top", &[(".mason/mason.toml", &a_def)]);
    let b = w.task("adds the key at the end", &[(".mason/mason.toml", &b_def)]);
    wait_for_reporting(
        "both to be sent back",
        120,
        || w.sent_back(a).is_some() && w.sent_back(b).is_some(),
        || report(&w, &[a, b]),
    );
    for t in [a, b] {
        let why = w.sent_back(t).unwrap();
        assert!(
            why.contains(&format!("#{}", a.0)) && why.contains(&format!("#{}", b.0)),
            "{why}"
        );
        assert!(why.contains("github_only") && why.contains("line"), "{why}");
    }
    assert!(!w.landed(a) && !w.landed(b));
    assert_eq!(sh(&w.s.origin, &["rev-parse", "main"]), before);
}

#[test]
fn a_branch_with_an_invalid_definition_goes_back_at_submit() {
    let w = solo();
    let bad = DEF.replace("level = \"unit\"", "level = \"unit\"\nlevel = \"unit\"");
    let t = w.task("breaks the definition", &[(".mason/mason.toml", &bad)]);
    wait_for_reporting(
        "the task to be sent back",
        120,
        || w.sent_back(t).is_some(),
        || report(&w, &[t]),
    );
    let why = w.sent_back(t).unwrap();
    assert!(
        why.contains(".mason/mason.toml") && why.contains("line"),
        "{why}"
    );
    assert!(!w.landed(t));
}

#[test]
fn a_valid_definition_change_lands() {
    let w = solo();
    let def = with_key("command = \"sh checks.sh\"");
    let t = w.task("adds a key", &[(".mason/mason.toml", &def)]);
    wait_for_reporting(
        "the change to land",
        120,
        || w.landed(t),
        || report(&w, &[t]),
    );
    assert!(sh(&w.s.origin, &["show", "main:.mason/mason.toml"]).contains("github_only = true"));
}

#[test]
fn the_check_runs_under_a_testing_pause() {
    let w = base();
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let owner = w.d.cfg.owner_names[0].clone();
    testing_pause::start_sized(
        &w.d,
        pid,
        "landing",
        "until_empty",
        &[],
        2,
        "queue is long",
        &owner,
        mason_daemon::daemon::now_ms(),
        2,
    )
    .unwrap();
    let a_def = with_key("command = \"sh checks.sh\"");
    let b_def = with_key("level = \"unit\"");
    let a = w.task("adds the key at the top", &[(".mason/mason.toml", &a_def)]);
    let b = w.task("adds the key at the end", &[(".mason/mason.toml", &b_def)]);
    // Batched together, both are refused; one after the other, the first lands and the second
    // is refused against what it left on the base. Either way the key lands at most once.
    wait_for_reporting(
        "one of them to be sent back",
        120,
        || w.sent_back(a).is_some() || w.sent_back(b).is_some(),
        || report(&w, &[a, b]),
    );
    let on_main = sh(&w.s.origin, &["show", "main:.mason/mason.toml"]);
    assert!(on_main.matches("github_only").count() <= 1, "{on_main}");
    let why = w.sent_back(a).or_else(|| w.sent_back(b)).unwrap();
    assert!(why.contains("github_only"), "{why}");
}
