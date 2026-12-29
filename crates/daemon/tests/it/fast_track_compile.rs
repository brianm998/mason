// SPDX-License-Identifier: GPL-3.0-or-later

//! The fast track (a `tests:all` debt) skips every test suite but keeps the `compile_only` ones
//! (#2952): on 2026-12-15 a whole batch landed with every member fast-tracked and nothing
//! compiled for Windows. `beta` is made compile-only here; `alpha` is a test suite.

use crate::support;
use mason_core::TaskId;
use support::lw::*;
use support::*;

const TIERS: &str =
    "window = \"2s\"\nmax_size = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\", \"beta\"]\n";

/// A fast-tracked task runs its skipped suites in an entry check of its own first (#4454). Here
/// that check finds the tree clean, so the red is left for the batch under test to find.
const ENTRY_CLEAN: &str = r#"#!/bin/sh
case "${PWD##*/}" in scratch-entry*) rm -f a/red.alpha a/red.beta ;; esac
exec sh checks.sh "$1"
"#;

fn world_compile() -> W {
    world_built_tweaked(TIERS, "", &[("entry.sh", ENTRY_CLEAN)], false, &|d| {
        let mut d = d.replacen("[suite.beta]\n", "[suite.beta]\ncompile_only = true\n", 1);
        for n in ["alpha", "beta"] {
            let command = format!("command = \"sh checks.sh {n}\"");
            assert!(d.contains(&command), "suite {n} in the definition");
            d = d.replacen(&command, &format!("command = \"sh entry.sh {n}\""), 1);
        }
        d.replacen(
            "\"a/**\" = [\"alpha\"]",
            "\"a/**\" = [\"alpha\", \"beta\"]",
            1,
        )
    })
}

fn fast_track(w: &W, t: TaskId) {
    w.d.store
        .add_debt(
            t.0,
            "scratch",
            mason_daemon::suites::ALL_TESTS,
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
}

fn notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect()
}

#[test]
fn a_tests_all_debt_skips_a_test_suite_and_keeps_a_compile_only_one() {
    let w = world_compile();
    let t = w.task("one", &[("x/one.txt", "1")]);
    let def = w.d.current_def(w.d.project_id_by_name("scratch").unwrap());
    assert!(def.testing.suite("beta").is_some_and(|s| s.compile_only));
    assert!(def.testing.suite("alpha").is_some_and(|s| !s.compile_only));
    fast_track(&w, t);
    assert!(mason_daemon::suites::skip_for(&w.d, t, "alpha", "test").is_some());
    assert!(mason_daemon::suites::skip_for(&w.d, t, "beta", "test").is_none());
    // A debt that names the compile-only suite still skips it.
    w.d.store
        .add_debt(t.0, "scratch", "suite:beta", "owner", "brian", false, 0)
        .unwrap();
    assert!(mason_daemon::suites::skip_for(&w.d, t, "beta", "test").is_some());
}

#[test]
fn a_fast_tracked_batch_runs_the_compile_only_suite_and_skips_the_test_suite() {
    let w = world_compile();
    // `alpha` would be red, but it is a test suite and is skipped; `beta` is clean.
    let t = w.task_with("fast", &[("a/red.alpha", "x")], fast_track);
    wait_for("it to land", 240, || w.landed(t));
    assert!(w.on_main("a/red.alpha"));
    assert!(
        notes(&w)
            .iter()
            .any(|n| n.contains("fast track: compile-only checks ran: beta")),
        "{:?}",
        notes(&w)
    );
}

#[test]
fn a_compile_red_in_a_fast_tracked_batch_sends_back_the_member_that_caused_it() {
    let w = world_compile();
    let bad = w.task_with("bad", &[("a/red.beta", "x")], fast_track);
    wait_for("the culprit to go back", 240, || w.sent_back(bad).is_some());
    assert!(!w.landed(bad));
    assert!(!w.on_main("a/red.beta"));
}
