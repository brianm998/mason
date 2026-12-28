// SPDX-License-Identifier: GPL-3.0-or-later

//! The test groups at landing (`docs/test-groups.md`): once a group names `landing`, a batch
//! leaves out the tests of the other groups, and runs the ones it must. The suite stands in for
//! cargo: it writes what it was asked to run, so the `--skip` it was given shows what was left
//! out. No timing is asserted.

use crate::support::lw::{self, W};
use crate::support::*;
use mason_core::TaskId;

/// Writes its words to the log. A `hang-b.once` file in the tree makes the library of `b` block
/// the first time (with the `Running` blocks cargo prints, so the log says what finished); a
/// `red.cargo` file makes every run red.
const RUN: &str = r##"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
if [ -n "$(find . -name red.cargo -not -path "./.git/*")" ]; then
  echo "test redtest ... FAILED"; exit 1
fi
[ "$1" = rerun ] && { echo "test redtest ... ok"; exit 0; }
prev=""
for w in "$@"; do
  if [ "$prev" = "-p" ]; then
    echo "     Running unittests crates/$w/src/lib.rs (target/debug/deps/$w-0123456789abcdef)"
    echo "running 1 test"
    if [ "$w" = b ] && [ -e hang-b.once ] && [ ! -e "$log.hung" ]; then
      touch "$log.hung"; exec sleep 600
    fi
    echo "test $w::fast ... ok"
    echo
    echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured"
  fi
  prev="$w"
done
echo "test ran ... ok"
"##;

const LANDING: &str =
    "window = \"5s\"\nmax_size = 1\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\nnarrow = true\n";

/// `t_slow` and `u_slow` are slow, `t_fast` fast; `t_new` has no time.
const A: &str = "#[test]\nfn t_slow() {}\n\n#[test]\nfn t_fast() {}\n\n#[test]\nfn t_new() {}\n";
const B: &str = "#[test]\nfn u_slow() {}\n\n#[test]\nfn u_fast() {}\n";

fn groups(landing: bool) -> String {
    let at = if landing { "\"landing\", " } else { "" };
    format!(
        "\n[test_groups.fast]\nup_to_s = 1\nsteps = [\"develop\", \"testing\", {at}\"nightly\"]\n\n\
         [test_groups.slow]\nsteps = [\"nightly\"]\n"
    )
}

fn world(log: &std::path::Path, landing_toml: &str, filtered: bool, a: &str) -> W {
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
"Cargo.toml" = ["cargo"]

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
    );
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let (ma, mb, mc) = (manifest("a"), manifest("b"), manifest("c"));
    let w = lw::world_with(
        landing_toml,
        // A narrowing batch tier needs a full test behind it.
        &|_| {
            format!(
                "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\nwhen_quiet = \"24h\"\n{}",
                groups(filtered)
            )
        },
        &[
            (".mason/mason.toml", &def),
            ("run.sh", RUN),
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
            ),
            ("crates/a/Cargo.toml", &ma),
            ("crates/a/src/lib.rs", a),
            ("crates/b/Cargo.toml", &mb),
            ("crates/b/src/lib.rs", B),
            ("crates/c/Cargo.toml", &mc),
            ("crates/c/src/lib.rs", ""),
        ],
    );
    let times = [
        ("t_slow".to_string(), 60_000),
        ("u_slow".to_string(), 60_000),
        ("t_fast".to_string(), 10),
        ("u_fast".to_string(), 10),
    ];
    w.d.store
        .record_test_times(
            "scratch",
            "cargo",
            "local",
            &times,
            mason_daemon::daemon::now_ms(),
        )
        .unwrap();
    w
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

fn ran(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.starts_with("rerun"))
        .map(String::from)
        .collect()
}

fn land(w: &W, t: TaskId) {
    wait_for_reporting(
        "the task to land",
        240,
        || w.landed(t),
        || format!("{}\n{}", describe_task(&w.d, t), notes(w)),
    );
}

/// An edit of `a`'s library that touches none of its tests.
fn edit(base: &str) -> String {
    format!("{base}\npub fn more() {{}}\n")
}

#[test]
fn a_batch_leaves_the_slow_test_out_only_when_a_group_names_landing() {
    for filtered in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("ran");
        let w = world(&log, LANDING, filtered, A);
        land(&w, w.task("one", &[("crates/a/src/lib.rs", &edit(A))]));
        let ran = ran(&log);
        assert!(!ran.is_empty());
        assert_eq!(
            ran.iter().any(|l| l.contains("--skip t_slow")),
            filtered,
            "{ran:?}"
        );
        // The fast test and the one with no time run.
        assert!(
            ran.iter()
                .all(|l| !l.contains("t_fast") && !l.contains("t_new")),
            "{ran:?}"
        );
        let n = notes(&w);
        assert_eq!(
            n.contains("test groups: 1 of 3 picked tests left out (slow 1)"),
            filtered,
            "{n}"
        );
    }
}

#[test]
fn a_slow_test_the_batch_edits_or_was_filed_to_fix_runs() {
    for filed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("ran");
        let w = world(&log, LANDING, true, A);
        let body = if filed {
            edit(A)
        } else {
            A.replace("fn t_slow() {}", "fn t_slow() { assert!(true) }")
        };
        let t = w.task_with("one", &[("crates/a/src/lib.rs", &body)], |w, t| {
            if filed {
                let now = mason_daemon::daemon::now_ms();
                w.d.store
                    .ledger_seen_red("cargo", "t_slow", "base", "0123456789abcdef", now)
                    .unwrap();
                w.d.store.ledger_set_fix("cargo", "t_slow", t.0).unwrap();
            }
        });
        land(&w, t);
        let ran = ran(&log);
        assert!(!ran.is_empty());
        assert!(
            ran.iter().all(|l| !l.contains("t_slow")),
            "filed {filed}: {ran:?}"
        );
    }
}

#[test]
fn a_suite_whose_whole_pick_is_slow_is_not_run_and_the_batch_lands() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let slow = "#[test]\nfn t_slow() {}\n";
    let w = world(&log, LANDING, true, slow);
    land(&w, w.task("one", &[("crates/a/src/lib.rs", &edit(slow))]));
    assert!(ran(&log).is_empty(), "{:?}", ran(&log));
    let n = notes(&w);
    assert!(n.contains("not run, nothing in this step's groups"), "{n}");
}

#[test]
fn a_suite_that_cannot_be_narrowed_is_filtered_whole() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log, LANDING, true, A);
    // The workspace manifest reaches every target.
    let manifest = "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n# changed\n";
    land(&w, w.task("one", &[("Cargo.toml", manifest)]));
    let ran = ran(&log);
    assert!(
        ran.iter()
            .any(|l| l.contains("--workspace") && l.contains("--skip t_slow")),
        "{ran:?}"
    );
    assert!(notes(&w).contains("the batch runs it whole because"));
}

#[test]
fn the_rerun_of_a_cut_off_run_keeps_the_filter() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = world(&log, LANDING, true, A);
    let t = w.task(
        "one",
        &[
            ("crates/a/src/lib.rs", &edit(A)),
            ("crates/b/src/lib.rs", &edit(B)),
            ("hang-b.once", "x"),
        ],
    );
    land(&w, t);
    let n = notes(&w);
    assert!(n.contains("test executables had finished green"), "{n}");
    let ran = ran(&log);
    let of_b: Vec<&String> = ran.iter().filter(|l| l.starts_with("-p b")).collect();
    assert_eq!(of_b.len(), 2, "the cut run and its rerun: {ran:?}");
    assert!(of_b.iter().all(|l| l.contains("--skip u_slow")), "{ran:?}");
}

#[test]
fn the_re_check_after_a_split_keeps_the_filter() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let landing =
        "window = \"5s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\nnarrow = true\n";
    let w = world(&log, landing, true, A);
    let good = w.task("one", &[("crates/a/src/lib.rs", &edit(A))]);
    let bad = w.task(
        "two",
        &[
            ("crates/b/src/lib.rs", &edit(B)),
            ("crates/b/red.cargo", "boom"),
            // The failing test is this task's own, so the search tries it alone first and
            // the rest is checked again, not landed by the way.
            ("crates/b/tests/red.rs", "#[test]\nfn redtest() {}\n"),
        ],
    );
    let other = w.task("three", &[("crates/c/src/lib.rs", "pub fn three() {}\n")]);
    wait_for_reporting(
        "the innocent tasks to land and the culprit to go back",
        300,
        || w.landed(good) && w.landed(other) && w.sent_back(bad).is_some(),
        || format!("{}\n{:?}", notes(&w), ran(&log)),
    );
    let ran = ran(&log);
    let n = notes(&w);
    assert!(n.contains("re-check narrowed"), "{n}\n{ran:?}");
    let of_b: Vec<&String> = ran.iter().filter(|l| l.contains("-p b")).collect();
    assert!(!of_b.is_empty(), "{ran:?}");
    assert!(of_b.iter().all(|l| l.contains("--skip u_slow")), "{ran:?}");
}

#[test]
fn the_post_land_run_keeps_the_filter() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let landing = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
        [[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\n";
    let w = world(&log, landing, true, A);
    let t = w.task("one", &[("crates/a/src/lib.rs", &edit(A))]);
    land(&w, t);
    wait_for_reporting(
        "the post-land run",
        240,
        || {
            w.d.store
                .postland_pending()
                .unwrap()
                .is_empty()
                && !ran(&log).is_empty()
        },
        || notes(&w),
    );
    let ran = ran(&log);
    assert!(
        ran.iter().all(|l| l.contains("--skip t_slow")),
        "{ran:?}\n{}",
        notes(&w)
    );
}
