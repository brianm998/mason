// SPDX-License-Identifier: GPL-3.0-or-later

//! The re-check after a split (#2262) when a green half of the batch landed early (#2775): the
//! base then differs from the red round's only by that batch's own landings, and the round still
//! narrows over the parked tasks' files. Any other movement of the base keeps the whole pick.
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support::lw::{self, W};
use crate::support::*;
use mason_core::*;

const NARROW: &str = r##"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
echo "# args: $*"
case "$1" in
  rerun) i=0; while [ -f "$log.hold" ] && [ "$i" -lt 1500 ]; do sleep 0.2; i=$((i + 1)); done ;;
esac
red="$(find . -name red.cargo -not -path "./.git/*" | head -1)"
echo "1..1"
if [ -n "$red" ]; then echo "not ok 1 - redtest"; exit 1; fi
echo "ok 1 - redtest"
"##;

fn world(log: &std::path::Path) -> W {
    let def = format!(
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
    let landing =
        "window = \"60s\"\nmax_size = 4\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\nnarrow = true\n";
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let (a, b, c, d) = (manifest("a"), manifest("b"), manifest("c"), manifest("d"));
    lw::world_with(
        landing,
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
            ("crates/d/Cargo.toml", &d),
            ("crates/d/src/lib.rs", ""),
        ],
    )
}

fn four(w: &W) -> [TaskId; 4] {
    [
        w.task("one", &[("crates/a/src/lib.rs", "pub fn one() {}\n")]),
        w.task(
            "two",
            &[
                ("crates/b/src/lib.rs", "pub fn two() {}\n"),
                ("crates/b/red.cargo", "boom"),
            ],
        ),
        w.task("three", &[("crates/c/src/lib.rs", "pub fn three() {}\n")]),
        w.task("four", &[("crates/d/src/lib.rs", "pub fn four() {}\n")]),
    ]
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

fn settle(w: &W, log: &std::path::Path, ids: [TaskId; 4]) {
    let report = || {
        format!(
            "notes:\n{}\nsuite runs:\n{}",
            notes(w),
            std::fs::read_to_string(log).unwrap_or_default()
        )
    };
    wait_for_reporting(
        "the innocent tasks to land",
        240,
        || w.landed(ids[0]) && w.landed(ids[2]) && w.landed(ids[3]),
        report,
    );
    wait_for_reporting(
        "the culprit to go back",
        60,
        || w.sent_back(ids[1]).is_some(),
        report,
    );
}

#[test]
fn a_base_moved_only_by_the_batchs_early_landings_never_reads_as_moved() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log);
    let ids = four(&w);
    settle(&w, &log, ids);
    let n = notes(&w);
    assert!(n.contains("landed early"), "{n}");
    // The batch's own early landings are no reason for a whole pick; when a re-check ran, its
    // note names them.
    assert!(!n.contains("the base moved since the red round"), "{n}");
}

#[test]
fn an_unrelated_commit_on_the_base_keeps_the_whole_pick() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let hold = dir.path().join("ran.hold");
    std::fs::write(&hold, "").unwrap();
    let w = world(&log);
    let ids = four(&w);
    wait_for_reporting(
        "the red tests to run alone",
        180,
        || std::fs::read_to_string(&log).is_ok_and(|t| t.lines().any(|l| l.starts_with("rerun"))),
        || notes(&w),
    );
    w.s.push_files(&[("shared.txt", "moved\n")], "the base moves");
    std::fs::remove_file(&hold).unwrap();
    settle(&w, &log, ids);
    assert!(w.on_main("shared.txt"));
    let n = notes(&w);
    assert!(!n.contains("the base moved only by"), "{n}");
}
