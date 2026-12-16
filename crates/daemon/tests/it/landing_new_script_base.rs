// SPDX-License-Identifier: GPL-3.0-or-later

//! A script a batch member adds is not at the base, so the base cannot have run it: its base
//! reading is "absent", not green. A new script whose only failures are tests red at the base is
//! excused; one that fails for its own reasons is the adding member's, with no bisect. A script the
//! base has keeps its reading. Nothing here asserts a duration.

use crate::support::lw::*;
use crate::support::*;
use mason_daemon::suites::{judge_absent_scripts, new_script_known_red, script_absent_at};
use std::process::Command;

/// `alpha` is red, naming the script `s2817`, when the tree has `scripts/exit/s2817.sh`.
const CHECKS: &str = r##"#!/bin/sh
echo "1..1"
if [ "$1" = alpha ] && [ -f scripts/exit/s2817.sh ]; then
  echo "not ok 1 - s2817"; echo "# panicked at scripts/exit/s2817.sh:1: it fails on its own"; exit 1
fi
echo "ok 1 - $1"
"##;

fn world_of() -> W {
    world(
        "window = \"2s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[on_red]\nladder = [\"blame-by-author\", \"bisect\"]\n",
        &[("checks.sh", CHECKS)],
    )
}

const OUTPUT: &str = "FAIL s2817\n    | running 1 test\n    | test access::tests::every_route_has_exactly_one_row_and_no_row_is_stale ... FAILED\n    | POST /newproject/{id}/plan/retry has 2 rows\nPASS s100\nFAIL s2818\n    | test own::tests::new_check ... FAILED\nFAIL s2819\n    | test access::tests::every_route_has_exactly_one_row_and_no_row_is_stale ... FAILED\n    | test own::tests::new_check ... FAILED\n";

const KNOWN: &str = "access::tests::every_route_has_exactly_one_row_and_no_row_is_stale";

fn v(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

fn judge(
    failing: &[&str],
    base: &[(String, String)],
    absent: &[&str],
) -> mason_daemon::suites::AbsentJudgement {
    judge_absent_scripts(
        &v(failing),
        &[],
        base,
        &[],
        OUTPUT,
        &|id| absent.contains(&id),
        &|n| n == KNOWN,
    )
}

#[test]
fn a_new_script_failing_only_on_a_base_red_test_is_excused() {
    let j = judge(&["s2817"], &[], &["s2817"]);
    assert_eq!(j.absent, v(&["s2817"]));
    assert_eq!(j.excused, v(&["s2817"]));
    assert_eq!(j.base_add.len(), 1);
    assert!(
        j.note.contains("s2817 is new") && j.note.contains(KNOWN),
        "{}",
        j.note
    );
}

#[test]
fn a_new_script_failing_on_its_own_is_absent_and_not_excused() {
    let j = judge(&["s2818"], &[], &["s2818"]);
    assert_eq!(j.absent, v(&["s2818"]));
    assert!(j.excused.is_empty() && j.base_add.is_empty() && j.note.is_empty());
    // One base red among its failures does not excuse the rest.
    let j = judge(&["s2819"], &[], &["s2819"]);
    assert_eq!(j.absent, v(&["s2819"]));
    assert!(j.excused.is_empty());
}

#[test]
fn a_script_the_base_has_keeps_its_reading() {
    let j = judge(&["s2817"], &[], &[]);
    assert_eq!(j, Default::default());
    // Read at the base already: not judged again.
    let seen = vec![("s2817".to_string(), String::new())];
    let j = judge(&["s2817"], &seen, &["s2817"]);
    assert_eq!(j, Default::default());
    // A name that is no script id is left alone.
    let j = judge(&["a::b"], &[], &["a::b"]);
    assert_eq!(j, Default::default());
}

#[test]
fn a_script_block_names_the_tests_it_fails_on() {
    let known = |n: &str| n == KNOWN;
    assert_eq!(
        new_script_known_red(OUTPUT, "s2817", &known),
        Some(v(&[KNOWN]))
    );
    assert_eq!(new_script_known_red(OUTPUT, "s2818", &known), None);
    // No block, or no test named in it: nothing to excuse by.
    assert_eq!(new_script_known_red(OUTPUT, "s9", &known), None);
    assert_eq!(
        new_script_known_red("FAIL s5\n    | boom\n", "s5", &known),
        None
    );
}

#[test]
fn a_script_is_absent_at_a_base_that_lacks_the_file() {
    let d = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .args(args)
            .current_dir(d.path())
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    std::fs::create_dir_all(d.path().join("scripts/exit")).unwrap();
    std::fs::write(d.path().join("scripts/exit/s1.sh"), "true\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    assert!(!script_absent_at(d.path(), "HEAD", "s1"));
    assert!(script_absent_at(d.path(), "HEAD", "s2817"));
}

#[test]
fn the_member_that_adds_a_failing_script_goes_back_with_no_split() {
    let w = world_of();
    let bad = w.task("adds a script", &[("scripts/exit/s2817.sh", "exit 1\n")]);
    let fine = w.task("fine", &[("b/ok.txt", "1")]);
    wait_for("the author to be sent back", 120, || {
        w.sent_back(bad).is_some()
    });
    wait_for("the other member to land", 120, || w.landed(fine));
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("s2817"), "{why}");
    let splits: usize =
        w.d.store
            .batches(Some("scratch"), 20)
            .unwrap()
            .iter()
            .map(|b| w.d.store.batch_splits(b.id).unwrap().len())
            .sum();
    assert_eq!(splits, 0, "no search was run");
    assert!(w.on_main("b/ok.txt") && !w.on_main("scripts/exit/s2817.sh"));
}
