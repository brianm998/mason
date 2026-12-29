// SPDX-License-Identifier: GPL-3.0-or-later

//! s3745 (#3567): a landing the owner let past its tests has them run on the new tip at once.
//! A test that fails there and not on the parent goes into the known-red ledger with a fix task;
//! what passes pays its part of the debt.
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support;
use mason_core::*;
use mason_daemon::postland_untested::DONE;
use mason_daemon::suites::{skip, OWED_TO_FULL_TEST};
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"1s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n";

/// Each run notes `<suite> <head> <checkout>` in the file `log.path` names, when the tree has
/// one. `alpha` also reports the tests of the marker files in the tree; `old.red` is red in the
/// base already.
const CHECKS: &str = r#"#!/bin/sh
n="$1"
has() { [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }
l="$(find . -name log.path -not -path "./.git/*" | head -1)"
[ -n "$l" ] && echo "$n $(git rev-parse HEAD) $(basename "$PWD")" >> "$(cat "$l")"
i=0; red=0
t() { i=$((i+1)); echo "$1 $i - $2"; [ "$1" = ok ] || red=1; }
t ok "$n"
if [ "$n" = alpha ]; then
  if has owed.rs; then t ok owed::owed_one; fi
  if has other.rs; then t ok other::other_one; fi
  # Model a regression that first appears on the landed tip. The old red
  # still runs on every checkout, including both sides of the base check.
  if has red.tests && [ "${PWD##*/}" = scratch-untested ]; then t "not ok" tests::broke_new; t "not ok" tests::broke_old; fi
  if has old.red; then t "not ok" tests::always_red; fi
fi
echo "1..$i"
exit $red
"#;

fn world(extra: &[(&str, &str)]) -> W {
    let mut files = vec![("checks.sh", CHECKS)];
    files.extend_from_slice(extra);
    world_built(TOML, &files)
}

fn skipped(w: &W, title: &str, files: &[(&str, &str)]) -> TaskId {
    skipped_with_debt(w, title, files).0
}

/// Capture the owner's debt before admission. Deferring repayment to the full test
/// still allows settlement from a recorded suite green.
fn skipped_with_debt(w: &W, title: &str, files: &[(&str, &str)]) -> (TaskId, mason_store::DebtRow) {
    let mut debt = None;
    let task = w.task_with(title, files, |w, t| {
        let why = format!("{OWED_TO_FULL_TEST}in a hurry");
        let id = skip(&w.d, t, "step:test", &why, "owner", false).unwrap();
        debt = w.d.store.debt(id).unwrap();
    });
    (task, debt.unwrap())
}

/// The batch that landed `t`: `(head, note)`.
fn batch_of(w: &W, t: TaskId) -> Option<(String, String)> {
    let id = t.0.to_string();
    w.d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .into_iter()
        .find(|b| b.landed.split(',').any(|x| x.trim() == id))
        .map(|b| (b.head, b.note))
}

fn checked(w: &W, t: TaskId) -> (String, String) {
    wait_for("the task to land", 300, || w.landed(t));
    wait_for("the check of the new tip", 300, || {
        batch_of(w, t).is_some_and(|(_, n)| n.contains(DONE))
    });
    batch_of(w, t).unwrap()
}

#[test]
fn a_skipped_landing_runs_its_own_tests_on_the_new_tip() {
    let w = world(&[]);
    let log = w.s.root.path().join("runs.log");
    let t = skipped(
        &w,
        "untested",
        &[("a/x.txt", "1"), ("a/log.path", &log.to_string_lossy())],
    );
    let (head, note) = checked(&w, t);
    assert!(
        note.contains(mason_daemon::postland_untested::QUEUED),
        "{note}"
    );
    let runs = std::fs::read_to_string(&log).unwrap_or_default();
    let want = format!("alpha {head} scratch-untested");
    assert!(runs.lines().any(|l| l == want), "{want} not in {runs}");
}

#[test]
fn a_red_there_enters_the_ledger_with_a_fix_task_naming_the_landed_task() {
    let w = world(&[("old.red", "1")]);
    let t = skipped(&w, "breaks", &[("a/red.tests", "1")]);
    let (head, note) = checked(&w, t);
    let rows = w.d.store.ledger().unwrap();
    let row = |test: &str| rows.iter().find(|r| r.test == test);
    for test in ["tests::broke_new", "tests::broke_old"] {
        let r = row(test).unwrap_or_else(|| panic!("{test} not ledgered: {note} {rows:?}"));
        assert_eq!((r.suite.as_str(), r.source.as_str()), ("alpha", "base"));
        assert_eq!(r.first_base, head);
        assert!(r.fix_task.is_some(), "{r:?}");
    }
    assert!(
        row("tests::always_red").is_none(),
        "red on the parent too: {note} {rows:?}"
    );
    let fix = row("tests::broke_new").unwrap().fix_task.unwrap();
    let world = w.d.world().unwrap();
    let task = &world.tasks[&TaskId(fix)];
    assert_eq!(
        task.title,
        format!("tests::broke_new fails on {}", &head[..10])
    );
    assert!(task.body.contains(&format!("#{}", t.0)), "{}", task.body);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    assert!(w.d.landing().post_land_hold(pid).is_none(), "no hold");
}

/// Without a by-name runner the landing minimum adds a separate suite debt,
/// which starts an immediate payment alongside the postland check. Let beta
/// handle the minimum so alpha's postland TAP remains independent.
fn debt_world() -> W {
    let files = [
        ("checks.sh", CHECKS),
        (
            "named.sh",
            r#"for name in "$@"; do echo "test $name ... ok"; done"#,
        ),
    ];
    world_built_tweaked(TOML, "", &files, false, &|def| {
        def.replace(
            "[suite.beta]",
            "[suite.beta]\nrerun = \"sh named.sh {tests}\"",
        )
    })
}

fn owed_tests(row: &mason_store::DebtRow) -> Vec<&str> {
    row.owed
        .lines()
        .filter_map(|l| l.strip_prefix("test:"))
        .collect()
}

#[test]
fn a_test_green_on_the_new_tip_pays_its_part_of_the_debt() {
    // Only alpha runs on the new tip. The skipped step also includes beta.
    let w = debt_world();
    let (part, initial) = skipped_with_debt(
        &w,
        "one of two",
        &[(
            "a/tests/owed.rs",
            "#[test]\nfn owed_one() {}\n#[test]\nfn owed_two() {}\n",
        )],
    );
    assert_eq!(initial.status, "open", "{initial:?}");
    assert_eq!(owed_tests(&initial), ["owed::owed_one", "owed::owed_two"]);
    let (_, note) = checked(&w, part);
    let rows = w.d.store.debts(Some(part.0), false).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(note.contains(&format!("{DONE}: green")), "{note}");
    mason_daemon::suites::settle_debts(&w.d);
    let left = w.d.store.debt(initial.id).unwrap().unwrap();
    assert_eq!(left.status, "open", "{note} {left:?}");
    assert_eq!(owed_tests(&left), ["owed::owed_two"], "{left:?}");
    drop(w);

    let w = debt_world();
    let (whole, initial) = skipped_with_debt(
        &w,
        "its only test",
        &[("a/tests/other.rs", "#[test]\nfn other_one() {}\n")],
    );
    assert_eq!(initial.status, "open", "{initial:?}");
    assert_eq!(owed_tests(&initial), ["other::other_one"]);
    let (_, note) = checked(&w, whole);
    let rows = w.d.store.debts(Some(whole.0), false).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(note.contains(&format!("{DONE}: green")), "{note}");
    let paid = w.d.store.debt(initial.id).unwrap().unwrap();
    assert_eq!(paid.status, "paid", "{note} {paid:?}");
    assert!(paid.how.contains("passed every test it owed"), "{paid:?}");
}

#[test]
fn a_landing_with_no_skipped_suite_queues_no_such_run() {
    let w = world(&[]);
    let t = w.task("tested", &[("a/x.txt", "1")]);
    wait_for("the task to land", 300, || w.landed(t));
    // The note is written before any member has its verdict.
    let (_, note) = batch_of(&w, t).unwrap();
    assert!(!note.contains("untested check"), "{note}");
}
