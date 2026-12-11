// SPDX-License-Identifier: GPL-3.0-or-later

//! #2262, decision 2087: after a red batch is split and the culprit parked, the round that
//! verifies the rest re-checks only what removing the parked tasks could change (their files'
//! pick plus the red tests), when the red round vouches for everything else: the same base, the
//! same remaining heads, a finished run, and no red but the tests the bisect ran alone. Otherwise
//! it runs the whole narrowed pick and the batch note says why.
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support::lw::{self, W};
use crate::support::*;
use mason_core::*;

/// The batch-tier suite: it writes the words it was run with as `# args:` (a TAP comment) and
/// is red, naming `redtest`, while a file `red.cargo` is anywhere in the tree. A run of `slow`
/// (its words name it) instead names `slowtest` failed and then runs past its time limit while
/// that file is there. A run of the red tests (`rerun`) waits while `<log>.hold` exists, so a test
/// can move the base during the search.
const NARROW: &str = r##"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
echo "# args: $*"
case "$1" in
  rerun) i=0; while [ -f "$log.hold" ] && [ "$i" -lt 1500 ]; do sleep 0.2; i=$((i + 1)); done ;;
esac
red="$(find . -name red.cargo -not -path "./.git/*" | head -1)"
echo "1..1"
case "$*" in
  *slow*)
    if [ -n "$red" ]; then echo "not ok 1 - slowtest"; sleep 60; fi
    echo "ok 1 - slowtest"; exit 0 ;;
esac
if [ -n "$red" ]; then echo "not ok 1 - redtest"; exit 1; fi
echo "ok 1 - redtest"
"##;

fn definition(log: &std::path::Path, slow: bool) -> String {
    let mut d = format!(
        r#"schema = 1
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
"crates/**" = ["cargo"]

[suite.cargo]
command = "sh narrow.sh {log} whole"
dev_command = "sh narrow.sh {log} {{tests_for_change}}"
rerun = "sh narrow.sh {log} rerun {{tests}}"
parser = "tap"
min_tests = 1
level = "unit"
"#,
        log = log.display()
    );
    if slow {
        d = d.replace(
            "\"crates/**\" = [\"cargo\"]",
            "\"crates/**\" = [\"cargo\", \"slow\"]",
        );
        d.push_str(&format!(
            "\n[suite.slow]\ncommand = \"sh narrow.sh {log} slow whole\"\ndev_command = \"sh narrow.sh {log} slow {{tests_for_change}}\"\nrerun = \"sh narrow.sh {log} rerun slow {{tests}}\"\nparser = \"tap\"\nmin_tests = 1\nlevel = \"unit\"\ntimeout = \"3s\"\n",
            log = log.display()
        ));
    }
    d
}

/// A project of three crates whose batch tier narrows `cargo` (and `slow`, when asked); a batch
/// forms when it holds three tasks.
fn world(log: &std::path::Path, slow: bool) -> W {
    let def = definition(log, slow);
    let suites = if slow {
        "[\"cargo\", \"slow\"]"
    } else {
        "[\"cargo\"]"
    };
    let landing = format!(
        "window = \"60s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = {suites}\nnarrow = true\n"
    );
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let (a, b, c) = (manifest("a"), manifest("b"), manifest("c"));
    lw::world_with(
        &landing,
        // Narrowing needs a full-test schedule behind it.
        &|_| {
            "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\nwhen_quiet = \"24h\"\n"
                .to_string()
        },
        &[
            (".mason/mason.toml", &def),
            ("narrow.sh", NARROW),
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
            ),
            ("crates/a/Cargo.toml", &a),
            ("crates/a/src/lib.rs", ""),
            ("crates/b/Cargo.toml", &b),
            ("crates/b/src/lib.rs", ""),
            ("crates/c/Cargo.toml", &c),
            ("crates/c/src/lib.rs", ""),
        ],
    )
}

/// Three tasks: `one` and `three` change crates a and c, `two` (the culprit) adds `culprit`.
fn three(w: &W, culprit: &[(&str, &str)]) -> [TaskId; 3] {
    let t1 = w.task("one", &[("crates/a/src/lib.rs", "pub fn one() {}\n")]);
    let t2 = w.task("two", culprit);
    let t3 = w.task("three", &[("crates/c/src/lib.rs", "pub fn three() {}\n")]);
    [t1, t2, t3]
}

fn settle(w: &W, log: &std::path::Path, [t1, t2, t3]: [TaskId; 3]) {
    let report = || {
        format!(
            "notes:\n{}\nsuite runs:\n{}\n{}\n{}",
            notes(w),
            std::fs::read_to_string(log).unwrap_or_default(),
            describe_task(&w.d, t1),
            describe_task(&w.d, t2)
        )
    };
    wait_for_reporting(
        "the innocent two to land",
        240,
        || w.landed(t1) && w.landed(t3),
        report,
    );
    wait_for_reporting(
        "the culprit to go back",
        60,
        || w.sent_back(t2).is_some(),
        report,
    );
    assert!(!w.on_main("crates/b/red.cargo") && !w.on_main("docs/red.cargo"));
}

fn batch_id(w: &W) -> u64 {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .map(|b| b.id)
        .min()
        .unwrap()
}

fn notes(w: &W) -> String {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .iter()
        .map(|b| b.note.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `# args:` of each suite run of round `round` of the batch, from its logs: the runs of
/// the red tests alone (`rerun ...`) and the others.
fn round_args(w: &W, round: u32) -> (Vec<String>, Vec<String>) {
    let id = batch_id(w);
    let dir =
        w.d.cfg
            .task_dir(0)
            .parent()
            .unwrap()
            .join("batches")
            .join(id.to_string());
    let prefix = format!("b{id}-r{round}-");
    let (mut reruns, mut picks) = (vec![], vec![]);
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if !n.starts_with(&prefix) || !n.ends_with(".log") {
            continue;
        }
        let t = std::fs::read_to_string(e.path()).unwrap_or_default();
        for l in t.lines() {
            let Some(a) = l.trim().strip_prefix("# args: ") else {
                continue;
            };
            if a.starts_with("rerun") {
                reruns.push(a.to_string());
            } else {
                picks.push(a.to_string());
            }
        }
    }
    (reruns, picks)
}

#[test]
fn the_round_after_the_split_runs_the_parked_tasks_pick_and_the_red_test() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log, false);
    let ids = three(
        &w,
        &[
            ("crates/b/src/lib.rs", "pub fn two() {}\n"),
            ("crates/b/red.cargo", "boom"),
        ],
    );
    settle(&w, &log, ids);
    let (reruns, picks) = round_args(&w, 2);
    let all = format!("reruns {reruns:?}, picks {picks:?}");
    assert!(reruns.iter().any(|a| a.contains("redtest")), "{all}");
    assert!(!picks.is_empty(), "{all}");
    for p in &picks {
        assert!(p.contains("-p b"), "{all}");
        assert!(!p.contains("-p a") && !p.contains("-p c"), "{all}");
    }
    let n = notes(&w);
    assert!(n.contains("re-check narrowed to"), "{n}");
    assert!(n.contains("over the parked tasks' 2 file(s)"), "{n}");
}

#[test]
fn a_base_that_moved_between_the_rounds_gets_the_whole_pick() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let hold = dir.path().join("ran.hold");
    std::fs::write(&hold, "").unwrap();
    let w = world(&log, false);
    let ids = three(
        &w,
        &[
            ("crates/b/src/lib.rs", "pub fn two() {}\n"),
            ("crates/b/red.cargo", "boom"),
        ],
    );
    wait_for_reporting(
        "the red tests to run alone",
        180,
        || std::fs::read_to_string(&log).is_ok_and(|t| t.lines().any(|l| l.starts_with("rerun"))),
        || {
            format!(
                "notes:\n{}\nsuite runs:\n{}\n{}",
                notes(&w),
                std::fs::read_to_string(&log).unwrap_or_default(),
                describe_task(&w.d, ids[0])
            )
        },
    );
    w.s.push_files(&[("shared.txt", "moved\n")], "the base moves");
    std::fs::remove_file(&hold).unwrap();
    settle(&w, &log, ids);
    let n = notes(&w);
    assert!(n.contains("the base moved since the red round"), "{n}");
    // The round that lands ran the remaining union's whole narrowed pick.
    let rounds: Vec<(Vec<String>, Vec<String>)> = (2..=4).map(|r| round_args(&w, r)).collect();
    assert!(
        rounds.iter().any(|(_, p)| {
            p.iter().any(|a| a.contains("-p a")) && p.iter().any(|a| a.contains("-p c"))
        }),
        "{rounds:?}"
    );
}

#[test]
fn a_red_round_with_a_suite_out_of_time_gets_the_whole_pick() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log, true);
    let ids = three(
        &w,
        &[
            ("crates/b/src/lib.rs", "pub fn two() {}\n"),
            ("crates/b/red.cargo", "boom"),
        ],
    );
    settle(&w, &log, ids);
    let n = notes(&w);
    assert!(n.contains("ran out of time"), "{n}");
    assert!(!n.contains("re-check narrowed to"), "{n}");
    let (_, picks) = round_args(&w, 2);
    assert!(picks.iter().any(|a| a.contains("-p a")), "{picks:?}");
    assert!(picks.iter().any(|a| a.contains("-p c")), "{picks:?}");
}

#[test]
fn a_parked_task_no_test_reads_leaves_only_the_red_test_to_run() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log, false);
    let ids = three(&w, &[("docs/red.cargo", "boom")]);
    settle(&w, &log, ids);
    let (reruns, picks) = round_args(&w, 2);
    let all = format!("reruns {reruns:?}, picks {picks:?}");
    assert!(reruns.iter().any(|a| a.contains("redtest")), "{all}");
    assert!(picks.is_empty(), "{all}");
    let n = notes(&w);
    assert!(
        n.contains("red test(s) alone: no test reads the parked tasks' 1 file(s)"),
        "{n}"
    );
    // Each test group of the red round named the red test once.
    assert!(n.contains("re-check narrowed to the "), "{n}");
}

#[test]
fn a_split_delta_result_is_never_read_as_a_whole_verification() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log, false);
    let suites = vec!["cargo".to_string()];
    let failing = std::collections::BTreeMap::from([("cargo".to_string(), vec!["redtest".into()])]);
    let filter = mason_daemon::landing::split_delta_filter(&suites, "abc", &failing, "narrow");
    assert!(filter.starts_with("split-delta|"), "{filter}");
    let key = mason_store::batch_run_key(&[(1, "h1".into()), (3, "h3".into())]);
    w.d.store
        .put_batch_run("scratch", "base", &key, &filter, true, "{}", 1)
        .unwrap();
    assert!(w
        .d
        .store
        .batch_run("scratch", "base", &key, &filter)
        .unwrap()
        .is_some());
    for whole in [
        "full|cargo|fast=false|narrow=narrow",
        "full|cargo|fast=false|narrow=whole",
        "rerun|cargo",
    ] {
        assert!(
            w.d.store
                .batch_run("scratch", "base", &key, whole)
                .unwrap()
                .is_none(),
            "{whole}"
        );
    }
}
