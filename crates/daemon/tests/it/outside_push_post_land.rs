// SPDX-License-Identifier: GPL-3.0-or-later

//! #3172: a push to the base that no landing made is tested at once. The watch notices the tip
//! moved, waits out the grace, and runs the post-land suites for the outside range; a red goes
//! into the known-red ledger with one fix task per error signature; a landing's own push is not
//! run again. Real git, real suites, the real coordinator, as in `postland_narrow.rs`; the pass
//! runs by hand on a clock the test gives it, and nothing is timed.

use crate::support;
use mason_core::*;
use mason_daemon::outside_push::{pass_at, GRACE_MS};
use support::lw::*;
use support::*;

/// `integration` reads this: red when `red.many` is in the tree, naming three tests; two fail with
/// one error and one with another.
const MANY: &str = r#"#!/bin/sh
echo "1..3"
if [ -n "$(find . -name red.many -not -path "./.git/*")" ]; then
  echo "---- t::one stdout ----"
  echo "thread 't::one' panicked at a.rs:1:1:"
  echo "no such table"
  echo "---- t::two stdout ----"
  echo "thread 't::two' panicked at a.rs:9:9:"
  echo "no such table"
  echo "---- t::three stdout ----"
  echo "thread 't::three' panicked at b.rs:2:2:"
  echo "a different failure"
  echo "not ok 1 - t::one"
  echo "not ok 2 - t::two"
  echo "not ok 3 - t::three"
  exit 1
fi
echo "ok 1 - t::one"
echo "ok 2 - t::two"
echo "ok 3 - t::three"
"#;

const TOML: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"before\"\n\
     [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
     [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";

fn tweak(d: String) -> String {
    d.replacen(
        "\"a/**\" = [\"alpha\"]",
        "\"a/**\" = [\"alpha\", \"integration\"]\n\"docs/**\" = []",
        1,
    )
    .replacen(
        "command = \"sh checks.sh integration\"",
        "command = \"sh many.sh\"",
        1,
    )
}

fn world() -> W {
    world_built_tweaked(TOML, "", &[("many.sh", MANY)], false, &tweak)
}

fn fix_titles(w: &W) -> Vec<String> {
    w.d.store
        .read_since(0, 100_000)
        .unwrap()
        .iter()
        .filter_map(|e| match &e.event.kind {
            EventKind::TaskFiled { title, .. } if title.contains(" is red on ") => {
                Some(title.clone())
            }
            _ => None,
        })
        .collect()
}

const T0: u64 = 1_000_000;

#[test]
fn an_outside_push_runs_the_post_land_suites_for_its_range() {
    let w = world();
    // The first look only notes where the base is.
    assert!(pass_at(&w.d, T0).is_empty());
    w.s.push_files(&[("a/x.txt", "1\n")], "hand merge");
    // The fetch interval has run out: the watch sees the push.
    sh(&w.s.repo, &["fetch", "-q", "--prune", "origin"]);
    // A new tip stands for the grace first: a landing may still be recording its head.
    assert!(pass_at(&w.d, T0 + 1).is_empty());
    assert!(pass_at(&w.d, T0 + GRACE_MS).is_empty());
    let ran = pass_at(&w.d, T0 + 1 + GRACE_MS);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0].project, "scratch");
    assert!(
        ran[0].suites.contains(&"integration".to_string()),
        "{ran:?}"
    );
    assert!(ran[0].green, "{ran:?}");
    assert!(ran[0].fixes.is_empty());
    // The tip was judged: another pass runs nothing.
    assert!(pass_at(&w.d, T0 + 2 + GRACE_MS).is_empty());
}

#[test]
fn its_reds_enter_the_ledger_with_one_fix_task_per_signature() {
    let w = world();
    assert!(pass_at(&w.d, T0).is_empty());
    w.s.push_files(&[("a/red.many", "x\n")], "hand merge that breaks it");
    // The fetch interval has run out: the watch sees the push.
    sh(&w.s.repo, &["fetch", "-q", "--prune", "origin"]);
    assert!(pass_at(&w.d, T0 + 1).is_empty());
    let ran = pass_at(&w.d, T0 + 1 + GRACE_MS);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(!ran[0].green, "{ran:?}");
    // Three tests, two error signatures: two tasks, not three.
    assert_eq!(ran[0].fixes.len(), 2, "{ran:?}");
    assert_eq!(fix_titles(&w).len(), 2, "{:?}", fix_titles(&w));
    let rows: Vec<_> =
        w.d.store
            .ledger()
            .unwrap()
            .into_iter()
            .filter(|r| r.suite == "integration" && r.source == "base")
            .collect();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows.iter().all(|r| r.fix_task.is_some()), "{rows:?}");
    let fix_of = |t: &str| rows.iter().find(|r| r.test == t).unwrap().fix_task;
    assert_eq!(fix_of("t::one"), fix_of("t::two"));
    assert_ne!(fix_of("t::one"), fix_of("t::three"));
    // The landing page says so.
    assert!(
        w.d.landing()
            .attention()
            .iter()
            .any(|(_, _, text)| text.contains("turned red at") && text.contains("(outside push)")),
        "{:?}",
        w.d.landing().attention()
    );
    // The same red is not filed again for the same tip.
    assert!(pass_at(&w.d, T0 + 2 + GRACE_MS).is_empty());
    assert_eq!(fix_titles(&w).len(), 2);
}

#[test]
fn a_landing_push_is_not_run_twice() {
    let w = world();
    assert!(pass_at(&w.d, T0).is_empty());
    let t = w.task("code", &[("a/x.txt", "1")]);
    wait_for("it to land", 300, || w.landed(t));
    // Landing made that push: the watch runs nothing for it, however long it stands.
    assert!(pass_at(&w.d, T0 + 1).is_empty());
    assert!(pass_at(&w.d, T0 + 1 + GRACE_MS).is_empty());
    assert!(pass_at(&w.d, T0 + 2 + GRACE_MS).is_empty());
    // A push beside it is outside, and is run once.
    w.s.push_files(&[("a/y.txt", "2\n")], "hand merge");
    // The fetch interval has run out: the watch sees the push.
    sh(&w.s.repo, &["fetch", "-q", "--prune", "origin"]);
    assert!(pass_at(&w.d, T0 + 3 + GRACE_MS).is_empty());
    assert_eq!(pass_at(&w.d, T0 + 4 + 2 * GRACE_MS).len(), 1);
    assert!(pass_at(&w.d, T0 + 5 + 2 * GRACE_MS).is_empty());
}
