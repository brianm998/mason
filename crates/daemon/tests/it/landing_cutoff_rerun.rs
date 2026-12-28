// SPDX-License-Identifier: GPL-3.0-or-later

//! s2688 (decision 2463): a landing batch whose run is cut off at its limit runs again only
//! what had not finished, not its whole pick; the test running far past its recorded time is
//! named, and a second cut-off blames the task that adds it while the rest lands.
//!
//! The suite is a stand-in for `cargo test` over a workspace of six crates: for each `-p` group
//! it prints cargo's `Running` blocks (every library first, then every crate's doc tests, as
//! cargo does) and a file named `hang-<crate>.<mode>` in the tree makes the library of that
//! crate block, naming the test `<crate>::slow` as libtest does after 60 s. The limit is a few
//! seconds. Nothing here asserts how long anything took.

use crate::support::lw::{self, W};
use crate::support::*;

/// `hang-<c>.always`: block in the library of crate `c`, naming `c::slow`; `hang-<c>.once`: the
/// same, the first time only (a marker outside the tree); `hang-plain.once`: block with no
/// cargo block printed at all (the log cannot say what finished). A run of the tests alone
/// (`rerun ...`) blocks on `<c>::slow` while `hang-<c>.always` is in the tree.
const RUN: &str = r##"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
tree_has() { [ -n "$(find . -name "$1" -not -path "./.git/*" | head -1)" ]; }
slow_for() { tree_has "hang-$1.always" || { tree_has "hang-$1.once" && [ ! -e "$log.hung-$1" ]; }; }
if [ "$1" = rerun ]; then
  shift
  for t in "$@"; do
    c="${t%%::*}"
    if tree_has "hang-$c.always" && [ "$t" = "$c::slow" ]; then
      echo "test $t has been running for over 60 seconds"; exec sleep 600
    fi
    echo "test $t ... ok"
  done
  exit 0
fi
if tree_has hang-plain.once && [ ! -e "$log.hung-plain" ]; then
  touch "$log.hung-plain"; echo "test z::zz ... ok"; exec sleep 600
fi
whole=""; libs=""; docs=""; cur=""; prev=""
flush() { if [ -n "$cur" ] && [ "$flagged" = 0 ]; then whole="$whole $cur"; fi; }
flagged=0
for w in "$@"; do
  if [ "$prev" = "-p" ]; then flush; cur="$w"; flagged=0; fi
  case "$w" in
    --lib) libs="$libs $cur"; flagged=1 ;;
    --doc) docs="$docs $cur"; flagged=1 ;;
  esac
  prev="$w"
done
flush
for c in $whole $libs; do
  echo "     Running unittests crates/$c/src/lib.rs (target/debug/deps/$c-0123456789abcdef)"
  echo "running 1 test"
  if slow_for "$c"; then
    touch "$log.hung-$c"
    echo "test $c::slow has been running for over 60 seconds"
    exec sleep 600
  fi
  echo "test $c::fast ... ok"
  echo
  echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured"
  echo
done
for c in $whole $docs; do
  echo "   Doc-tests $c"
  echo "running 0 tests"
  echo
  echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured"
  echo
done
"##;

fn definition(log: &std::path::Path) -> String {
    format!(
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
command = "sh run.sh {log} whole"
dev_command = "sh run.sh {log} {{tests_for_change}}"
rerun = "sh run.sh {log} rerun {{tests}}"
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"
timeout = "5s"
"#,
        log = log.display()
    )
}

/// Six crates; the batch tier narrows `cargo`; a batch forms when it holds three tasks.
fn world(log: &std::path::Path) -> W {
    let def = definition(log);
    let landing =
        "window = \"60s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\nnarrow = true\n";
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let crates: Vec<(String, String)> = ["a", "b", "c", "d", "e", "f"]
        .iter()
        .flat_map(|n| {
            [
                (format!("crates/{n}/Cargo.toml"), manifest(n)),
                (format!("crates/{n}/src/lib.rs"), String::new()),
            ]
        })
        .collect();
    let mut files: Vec<(&str, &str)> = vec![
        (".mason/mason.toml", &def),
        ("run.sh", RUN),
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
        ),
    ];
    files.extend(crates.iter().map(|(p, c)| (p.as_str(), c.as_str())));
    lw::world_with(
        landing,
        &|_| {
            "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\nwhen_quiet = \"24h\"\n"
                .to_string()
        },
        &files,
    )
}

/// Three tasks over crates a to e: `hang` is the file the second one adds beside its change to
/// crate d (none: it adds only the change).
fn three(w: &W, hang: Option<&str>) -> [mason_core::TaskId; 3] {
    let t1 = w.task(
        "one",
        &[
            ("crates/a/src/lib.rs", "pub fn a() {}\n"),
            ("crates/b/src/lib.rs", "pub fn b() {}\n"),
        ],
    );
    let mut files = vec![
        ("crates/c/src/lib.rs", "pub fn c() {}\n"),
        ("crates/d/src/lib.rs", "pub fn d() {}\n"),
    ];
    if let Some(h) = hang {
        files.push((h, "x"));
    }
    let t2 = w.task("two", &files);
    let t3 = w.task("three", &[("crates/e/src/lib.rs", "pub fn e() {}\n")]);
    [t1, t2, t3]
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

fn runs(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.starts_with("rerun"))
        .map(String::from)
        .collect()
}

#[test]
fn a_cut_off_run_reruns_only_what_did_not_finish_and_the_batch_lands() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log);
    // The library of d blocks the first time: a, b and c finished, d and e did not.
    let ids = three(&w, Some("crates/d/hang-d.once"));
    wait_for("all three to land", 300, || {
        ids.iter().all(|t| w.landed(*t))
    });
    let n = notes(&w);
    assert!(n.contains(mason_daemon::landing::TIMED_OUT_ONCE), "{n}");
    assert!(
        n.contains("3 of 5 test executables had finished green"),
        "{n}"
    );
    // Each group of the pick is one command: the first run got through a, b and c and was cut
    // off in d; the rerun is d and e alone.
    let ran = runs(&log);
    let lib = |c: &str| format!("-p {c} --lib");
    assert_eq!(
        ran,
        ["a", "b", "c", "d", "d", "e"].map(lib).to_vec(),
        "{ran:?}"
    );
}

#[test]
fn a_log_that_shows_no_finished_executable_runs_the_whole_pick_once() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log);
    let ids = three(&w, Some("crates/d/hang-plain.once"));
    wait_for("all three to land", 300, || {
        ids.iter().all(|t| w.landed(*t))
    });
    let n = notes(&w);
    assert!(n.contains(mason_daemon::landing::TIMED_OUT_ONCE), "{n}");
    assert!(!n.contains("test executables had finished"), "{n}");
    let ran = runs(&log);
    assert!(ran.len() >= 2, "{ran:?}");
    assert_eq!(ran[0], ran[1], "the whole pick again: {ran:?}");
}

#[test]
fn a_test_far_past_its_recorded_time_is_named_and_its_second_cut_off_blames_its_task() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log);
    // d::slow is recorded at a second; it was still running after a minute.
    w.d.store
        .record_test_times(
            "scratch",
            "cargo",
            "local",
            &[("d::slow".to_string(), 1_000)],
            1,
        )
        .unwrap();
    let [t1, t2, t3] = three(&w, Some("crates/d/hang-d.always"));
    wait_for("the innocent two to land", 400, || {
        w.landed(t1) && w.landed(t3)
    });
    wait_for("the task that hangs to go back", 60, || {
        w.sent_back(t2).is_some()
    });
    assert!(!w.on_main("crates/d/hang-d.always"));
    let n = notes(&w);
    assert!(
        n.contains("run in a shard of its own: d::slow"),
        "the hang is named: {n}"
    );
    assert!(
        n.contains(mason_daemon::landing::TIMED_OUT_TWICE) && n.contains(&format!("#{}", t2.0)),
        "{n}"
    );
}
