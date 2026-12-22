// SPDX-License-Identifier: GPL-3.0-or-later

//! #3532: only a real outside-push failure warrants a rerun, ledger entry and alert.

use crate::support::lw::*;
use crate::support::sh;
use mason_daemon::outside_push::{pass_at, Ran, GRACE_MS};

const LANDING: &str = r#"
mode = "direct"
window = "1s"
max_size = 5
verify = "before"
[[tier]]
name = "batch"
suites = ["integration", "alpha"]
[[tier]]
name = "lint"
suites = ["lint"]
[on_red]
ladder = ["rerun-failed", "bisect"]
"#;

// Count checkouts, not the suite runner's continuation passes in the same checkout.
const SCRIPTS: &str = r#"#!/bin/sh
if mkdir .counted 2>/dev/null; then echo run >> "$(cat a/log)"; fi
echo 'FAIL s1 (not run: out of time; run again)'
echo 'FAIL s2 (not run: out of time; run again)'
exit 1
"#;

const START: u64 = 1_000_000;
const READY: u64 = START + 1 + GRACE_MS;

fn pushed(red: bool) -> W {
    let w = world_built_tweaked(LANDING, "", &[("scripts.sh", SCRIPTS)], false, &|d| {
        d.replace(
            r#""a/**" = ["alpha"]"#,
            r#""a/**" = ["alpha", "integration"]"#,
        )
        .replace(
            "command = \"sh checks.sh integration\"\nparser = \"tap\"",
            r#"command = "sh scripts.sh"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'"#,
        )
    });
    assert!(pass_at(&w.d, START).is_empty());
    let log = w.s.root.path().join("runs");
    let mut files = vec![("a/log", log.to_str().unwrap())];
    if red {
        files.push(("a/red.alpha", "1"));
    }
    w.s.push_files(&files, "outside push");
    sh(&w.s.repo, &["fetch", "-q", "origin"]);
    assert!(pass_at(&w.d, START + 1).is_empty());
    w
}

fn run(w: &W, now: u64) -> Ran {
    let [ran]: [Ran; 1] = pass_at(&w.d, now).try_into().unwrap();
    ran
}

#[test]
fn an_outside_push_whose_only_red_is_unfinished_files_nothing_and_raises_no_alert() {
    let w = pushed(false);
    let ran = run(&w, READY);
    assert!(
        ran.unfinished && !ran.green && ran.fixes.is_empty(),
        "{ran:?}"
    );
    assert!(w.d.store.ledger().unwrap().is_empty());
    assert!(w.d.world().unwrap().tasks.is_empty());
    assert!(!w
        .d
        .landing()
        .attention()
        .iter()
        .any(|(_, _, text)| text.contains("(outside push)")));
    assert_eq!(run(&w, READY + 1).tip, ran.tip);
}

#[test]
fn an_unfinished_only_run_is_not_rerun() {
    let w = pushed(false);
    assert!(run(&w, READY).unfinished);
    assert_eq!(
        std::fs::read_to_string(w.s.root.path().join("runs")).unwrap(),
        "run\n"
    );
}

#[test]
fn a_real_failure_beside_an_unfinished_suite_files_one_task_for_the_failing_suite_only() {
    let w = pushed(true);
    let ran = run(&w, READY);
    assert!(!ran.green && !ran.unfinished, "{ran:?}");
    assert_eq!(ran.fixes.len(), 1, "{ran:?}");
    let rows = w.d.store.ledger().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].suite, "alpha");
    assert_eq!(rows[0].fix_task, Some(ran.fixes[0]));
    let world = w.d.world().unwrap();
    assert_eq!(world.tasks.len(), 1);
    let task = world.tasks.values().next().unwrap();
    assert!(task.title.contains("alpha"), "{}", task.title);
    assert!(!task.title.contains("unfinished"));
    assert!(w
        .d
        .landing()
        .attention()
        .iter()
        .any(|(_, _, text)| text.contains("(outside push)")));
}
