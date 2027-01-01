// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: the suite is a shell script.

//! Landing does not run a test again that a batch member's testing step passed, unless another
//! change could have touched it (`docs/test-groups.md`, decision 2965). The suite stands in for
//! cargo: it writes what it was asked to run, so the `--skip` it was given shows what was left
//! out. No timing is asserted.
//!
//! This is its own target because it sets the coverage map, which a process has one of.

mod support;
use mason_core::TaskId;
use mason_daemon::covmap::{self, CoverageMap};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use support::lw::{self, W};
use support::*;

/// Writes `one` or `both` (whether both `red-a.md` and `red-b.md` are in the tree) and its words
/// to the log. `named.cfg`: red, naming `a_two`, when both are and `a_two` is not skipped.
/// `unnamed.cfg`: red with no name when both are. `broken.md`: red, naming `a_three`.
///
/// For a test of later rounds: the first `<log>.hook<n>` there is is sourced once, and with
/// `<log>.print` the tests not skipped are printed as passed, but for `$flaky`, which fails.
const RUN: &str = r##"#!/bin/sh
log="$1"; shift
at=one
[ -e red-a.md ] && [ -e red-b.md ] && at=both
echo "$at $*" >> "$log"
case "$1" in
rerun) if [ -e "$log.print" ]; then shift; for n in "$@"; do echo "test $n ... ok"; done; exit 0; fi ;;
*)
  flaky=
  for h in "$log".hook*; do
    if [ -e "$h" ]; then mv "$h" "$log.done"; . "$log.done"; break; fi
  done
  if [ -e "$log.print" ]; then
    red=0
    for n in a_one a_two a_three a_new b_one; do
      case " $* " in *" --skip $n "*) continue;; esac
      if [ $n = "$flaky" ]; then echo "test $n ... FAILED"; red=1; else echo "test $n ... ok"; fi
    done
    exit $red
  fi ;;
esac
if [ -e broken.md ]; then echo "test a_three ... FAILED"; exit 1; fi
if [ $at = both ] && [ -e unnamed.cfg ]; then echo "it broke"; exit 1; fi
if [ $at = both ] && [ -e named.cfg ]; then
  case "$*" in *"--skip a_two"*) ;; *) echo "test a_two ... FAILED"; exit 1;; esac
fi
echo "test ran ... ok"
"##;

const A: &str = "pub fn fa() {}\n\n#[test]\nfn a_one() {}\n\n#[test]\nfn a_two() {}\n\n\
                 #[test]\nfn a_three() {}\n\n#[test]\nfn a_new() {}\n";
const B: &str = "pub fn fb() {}\n\n#[test]\nfn b_one() {}\n";

/// `a_two` also runs code of `b`; `a_new` is not in the map.
fn map() {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut m = CoverageMap::new("abc", 1);
        let fa = "crates/a/src/lib.rs::fa";
        let fb = "crates/b/src/lib.rs::fb";
        for (bin, name, fns) in [
            ("a/lib", "a_one", vec![fa]),
            ("a/lib", "a_two", vec![fa, fb]),
            ("a/lib", "a_three", vec![fa]),
            ("b/lib", "b_one", vec![fb]),
        ] {
            let fns: BTreeSet<String> = fns.into_iter().map(String::from).collect();
            m.insert_test(bin, name, &fns, &BTreeSet::new());
        }
        for bin in ["a/lib", "b/lib"] {
            m.bins.insert(bin.into(), String::new());
        }
        // Measured with the change to `fa` that the members carry: a test is stale, and so run
        // by landing's selection, only for what changes beyond it.
        let a = changed(A, "fa");
        for (file, text) in [
            ("crates/a/src/lib.rs", a.as_str()),
            ("crates/b/src/lib.rs", B),
        ] {
            for (name, hash) in mason_daemon::covtext::fn_hashes(text) {
                m.fn_hashes.insert(covmap::fn_key(file, &name), hash);
            }
            m.file_hashes
                .insert(file.into(), mason_daemon::covtext::residue_hash(text));
        }
        std::fs::write(covmap::file_in(dir.path()), m.encode()).unwrap();
        covmap::set_dir(dir.path().to_path_buf());
        dir
    });
}

struct World {
    w: W,
    _dir: tempfile::TempDir,
    log: PathBuf,
}

fn world(members: usize, extra_toml: &str, ladder: &str, turns: Value) -> World {
    world_with("", members, extra_toml, ladder, turns)
}

/// [`world`] with `top`, top-level keys of `landing.toml`.
fn world_with(top: &str, members: usize, extra_toml: &str, ladder: &str, turns: Value) -> World {
    world_full(top, members, extra_toml, ladder, turns, None, "run.sh")
}

/// [`world`] of one member, its suite going through the shard script's stand-in.
fn scripted_world(extra_toml: &str) -> World {
    world_full("", 1, extra_toml, "", json!([]), None, "test-shard.py")
}

/// The list file the stand-in was given: its `skip` and its `leave`.
fn list_file(log: &Path) -> (Vec<String>, Vec<String>) {
    let text = std::fs::read_to_string(log.with_extension("list")).expect("a list file");
    let v: Value = serde_json::from_str(&text).unwrap();
    let names = |k: &str| serde_json::from_value(v[k].clone()).unwrap();
    (names("skip"), names("leave"))
}

/// A stand-in for a suite that goes through `scripts/test-shard.py`: it keeps the list file it
/// was pointed at as `<log>.list`, then does what `run.sh` does.
const SHARD: &str = r##"#!/bin/sh
if [ -n "$MASON_RUN_JSON" ]; then
  cp "$MASON_RUN_JSON" "$1.list"
  r=$(sed -n 's/.*"first_report":"\([^"]*\)".*/\1/p' "$MASON_RUN_JSON")
  [ -n "$r" ] && [ -e "$1.first" ] && cp "$1.first" "$r"
fi
exec sh run.sh "$@"
"##;

/// The `regression` suite's stand-in: it says it ran and prints `reg.out`; red on a `FAILED` or
/// a `cut` line in it. With `fold` it commits to the tree under test first.
const REG: &str = r##"#!/bin/sh
echo reg >> "$1"
if [ "$2" = fold ] && [ ! -e assets/folded.txt ]; then
  echo x > assets/folded.txt
  git add assets/folded.txt
  git -c user.name=f -c user.email=f@fixture commit -qm folded || exit 2
  echo folded >> "$1"
fi
cat reg.out
! grep -q -e FAILED -e '^cut$' reg.out
"##;

/// The `lint` suite: green, but once for a `<log>.lintred`, after `<log>.hold` is gone.
const LINT: &str = r##"#!/bin/sh
echo '1..1'
if [ -e "$1.lintred" ]; then
  rm "$1.lintred"
  : > "$1.waiting"
  while [ -e "$1.hold" ]; do sleep 0.05; done
  echo 'not ok 1 - lint'
  exit 1
fi
echo 'ok 1 - lint'
"##;

/// The `regression` suite of a world: what it prints, and whether it folds.
struct Reg {
    out: &'static str,
    fold: bool,
}

/// [`world_with`], with a `regression` suite when `reg` is given. `script` is what the suite's
/// `dev_command` runs.
fn world_full(
    top: &str,
    members: usize,
    extra_toml: &str,
    ladder: &str,
    turns: Value,
    reg: Option<&Reg>,
    script: &str,
) -> World {
    map();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let definition = format!(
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
"**.cfg" = ["cargo"]
"**.md" = ["cargo"]
"assets/**" = []

[suite.cargo]
command = "sh run.sh {log} whole"
dev_command = "sh {script} {log} {{tests_for_change}}"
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
    // A `regression` suite with the shard script's stand-in: the suite is the one the daemon
    // gives a first list.
    let cargo = match reg {
        Some(_) if script == "test-shard.py" => "cargo-workspace",
        _ => "cargo",
    };
    let definition = definition
        .replace("[suite.cargo]", &format!("[suite.{cargo}]"))
        .replace("[\"cargo\"]", &format!("[\"{cargo}\"]"));
    let definition = match reg {
        Some(r) => format!(
            "{definition}\n[suite.regression]\ncommand = \"sh reg.sh {} {}\"\nparser = \"regex\"\n\
             pass_regex = '^test (.+) \\.\\.\\. ok$'\nfail_regex = '^test (.+) \\.\\.\\. FAILED$'\n\
             min_tests = 1\nlevel = \"landing\"\nkeep_on_skip = true\n",
            log.display(),
            if r.fold { "fold" } else { "" }
        ),
        None => definition,
    };
    let definition = if ladder.contains("\"lint\"") {
        format!(
            "{definition}\n[suite.lint]\ncommand = \"sh lint.sh {}\"\nparser = \"tap\"\n\
             min_tests = 1\nlevel = \"unit\"\ntimeout = \"120s\"\n",
            log.display()
        )
    } else {
        definition
    };
    let landing = format!(
        "window = \"5s\"\nmax_size = {members}\n{top}[[tier]]\nname = \"batch\"\nsuites = [\"{cargo}\"]\n\
         narrow = true\n{ladder}"
    );
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    // a depends on b, so that the selection looks at a's tests for a change in b.
    let ma = manifest("a") + "[dependencies]\nb = { path = \"../b\" }\n";
    let mb = manifest("b");
    let extra = format!(
        "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\n\
         when_quiet = \"24h\"\n{extra_toml}"
    );
    let script = json!({"turns": [turns]});
    let scratch = Scratch::new("true", script);
    scratch.write_project("scratch", "true", &extra);
    scratch.push_files(
        &[
            (".mason/mason.toml", &definition),
            (".mason/landing.toml", &landing),
            ("run.sh", RUN),
            ("test-shard.py", SHARD),
            ("lint.sh", LINT),
            (
                "Cargo.toml",
                "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
            ),
            ("crates/a/Cargo.toml", &ma),
            ("crates/a/src/lib.rs", A),
            ("crates/b/Cargo.toml", &mb),
            ("crates/b/src/lib.rs", B),
            ("data.cfg", "base"),
            ("assets/data.txt", "base"),
        ],
        "project setup",
    );
    if let Some(r) = reg {
        scratch.push_files(
            &[
                ("reg.sh", REG),
                ("reg.out", r.out),
                (
                    ".mason/regression-tests.txt",
                    "-p a --lib -- a_one a_two # why\n",
                ),
            ],
            "the regression set",
        );
    }
    lw::retry_git(&scratch.repo, &["fetch", "-q", "origin"]);
    let d = scratch.start_with(|c| {
        c.env_retry = std::time::Duration::from_millis(200);
        c.debt_interval = std::time::Duration::ZERO;
        c.landing_window_always = true;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    World {
        w: W { s: scratch, d },
        _dir: dir,
        log,
    }
}

fn rev(repo: &Path, what: &str) -> String {
    mason_landing::git::run(repo, &["rev-parse", what])
        .unwrap()
        .trim()
        .to_string()
}

/// Record that `t`'s testing step passed `names` (`kind`: its own runs, or a `run_check`'s) on
/// the tree of its branch, over the base as it is now.
fn passed(w: &W, t: TaskId, kind: &str, names: &[&str]) {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let def = w.d.current_def(pid);
    let suite = def.testing.suite("cargo").unwrap();
    let hash = mason_daemon::suites::family_hash(&def, suite);
    let tree = rev(&w.s.repo, &format!("mason/scratch/t{}^{{tree}}", t.0));
    let base = rev(&w.s.repo, "origin/main");
    let now = mason_daemon::daemon::now_ms();
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    w.d.store
        .put_task_step_green(t.0, &tree, &base, 1, now)
        .unwrap();
    w.d.store
        .put_test_greens("scratch", &hash, &tree, kind, &names, t.0, now)
        .unwrap();
}

const ALL: &[&str] = &["a_one", "a_two", "a_new"];

/// `base` with the body of its `fn name` changed: a change that reaches what ran it.
fn changed(base: &str, name: &str) -> String {
    let was = format!("pub fn {name}() {{}}");
    assert!(base.contains(&was));
    base.replace(&was, &format!("pub fn {name}() {{ let _x = 1; }}"))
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

fn ran(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.contains(" rerun "))
        .map(String::from)
        .collect()
}

fn land(t: &World, task: TaskId) {
    wait_for_reporting(
        "the task to land",
        240,
        || t.w.landed(task),
        || {
            format!(
                "{}\n{}\n{:?}",
                describe_task(&t.w.d, task),
                notes(&t.w),
                ran(&t.log)
            )
        },
    );
}

/// The names of [`ALL`] the run that had `a_three` to run was told to skip.
fn skipped(line: &str) -> Vec<&'static str> {
    ["a_one", "a_two", "a_new"]
        .into_iter()
        .filter(|n| format!("{line} ").contains(&format!("--skip {n} ")))
        .collect()
}

/// One task that edits `a`, with `seed` run once it exists. What its batch skipped.
fn alone(seed: impl FnOnce(&W, TaskId)) -> (Vec<&'static str>, String) {
    let t = world(1, "", "", json!([]));
    let a = changed(A, "fa");
    let task = t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], seed);
    land(&t, task);
    let ran = ran(&t.log);
    assert!(!ran.is_empty(), "{}", notes(&t.w));
    (skipped(&ran[0]), notes(&t.w))
}

#[test]
fn a_whole_target_pick_leaves_out_what_the_member_passed_on_the_same_tree() {
    // The batch's tree is the member's own: even a test the map does not know counts.
    let (skip, n) = alone(|w, t| passed(w, t, "tree", ALL));
    assert_eq!(skip, ["a_one", "a_two", "a_new"], "{n}");
    assert!(
        n.contains("3 test(s) left out because a member already passed them"),
        "{n}"
    );
}

#[test]
fn what_the_testing_step_passed_on_this_mac_is_not_run_again() {
    let (skip, n) = alone(|w, t| passed(w, t, "local-step", ALL));
    assert_eq!(skip, ["a_one", "a_two", "a_new"], "{n}");
}

#[test]
fn a_local_pass_of_a_name_two_files_hold_is_not_taken() {
    let t = world(1, "", "", json!([]));
    t.w.s.push_files(
        &[("crates/b/tests/twin.rs", "#[test]\nfn a_one() {}\n")],
        "a second a_one",
    );
    let a = changed(A, "fa");
    let task =
        t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |w, id| {
            passed(w, id, "local-step", ALL)
        });
    land(&t, task);
    let ran = ran(&t.log);
    assert_eq!(
        skipped(&ran[0]),
        ["a_two", "a_new"],
        "{ran:?}\n{}",
        notes(&t.w)
    );
}

#[test]
fn a_smoke_or_regression_set_line_runs_though_a_member_passed_it() {
    let t = world(1, "", "", json!([]));
    t.w.s.push_files(
        &[
            (".mason/smoke-tests.txt", "-p a --lib -- a_one\n"),
            (".mason/regression-tests.txt", "-p a --lib -- a_two # why\n"),
        ],
        "sets",
    );
    let a = changed(A, "fa");
    let task =
        t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |w, id| {
            passed(w, id, "tree", ALL)
        });
    land(&t, task);
    let ran = ran(&t.log);
    assert_eq!(skipped(&ran[0]), ["a_new"], "{ran:?}\n{}", notes(&t.w));
}

#[test]
fn a_known_red_a_fix_and_a_red_of_the_member_run_though_passed() {
    let (skip, n) = alone(|w, t| {
        passed(w, t, "tree", ALL);
        let now = mason_daemon::daemon::now_ms();
        w.d.store
            .ledger_seen_red("cargo", "a_one", "base", "0123456789abcdef", now)
            .unwrap();
    });
    assert_eq!(skip, ["a_two", "a_new"], "known red: {n}");
    // An entry that ran out: only the task filed to fix it keeps the test in.
    let (skip, n) = alone(|w, t| {
        passed(w, t, "tree", ALL);
        w.d.store
            .ledger_seen_red("cargo", "a_one", "base", "0123456789abcdef", 1)
            .unwrap();
        w.d.store.ledger_set_fix("cargo", "a_one", t.0).unwrap();
    });
    assert_eq!(skip, ["a_two", "a_new"], "filed to fix: {n}");
    let (skip, n) = alone(|w, t| {
        passed(w, t, "tree", ALL);
        w.d.store
            .put_task_step_red(t.0, "cargo", &["a_two".to_string()])
            .unwrap();
    });
    assert_eq!(skip, ["a_one", "a_new"], "red in its last round: {n}");
}

#[test]
fn a_pass_the_testing_step_credited_from_run_check_is_not_run_again() {
    let groups =
        "\n[test_groups.fast]\nup_to_s = 1\nsteps = [\"develop\", \"testing\", \"nightly\"]\n\n\
                  [test_groups.slow]\nsteps = [\"nightly\"]\n";
    let t = world(1, groups, "", json!([]));
    t.w.d
        .store
        .record_test_times(
            "scratch",
            "cargo",
            "local",
            &[("a_one".to_string(), 10)],
            mason_daemon::daemon::now_ms(),
        )
        .unwrap();
    let a = changed(A, "fa");
    let task =
        t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |w, id| {
            passed(w, id, "develop", &["a_one"])
        });
    land(&t, task);
    let ran = ran(&t.log);
    assert_eq!(skipped(&ran[0]), ["a_one"], "{ran:?}\n{}", notes(&t.w));
}

#[test]
fn what_the_base_gained_since_the_members_step_is_run_again() {
    let (skip, n) = alone(|w, t| {
        passed(w, t, "tree", ALL);
        w.s.push_files(&[("crates/b/src/lib.rs", &changed(B, "fb"))], "drift");
    });
    // a_two runs the code of b that changed; a_new, which the map never measured, runs with
    // the pick of its binary.
    assert_eq!(skip, ["a_one"], "{n}");
}

/// Two members: one edits `a` and passed [`ALL`], the other brings `files`. The second is filed
/// before the first is admitted, so that one batch takes both; the markers make its run say so.
fn two(files: &[(&str, &str)]) -> (World, TaskId, TaskId) {
    let t = world(2, "", "", json!([]));
    let a = changed(A, "fa");
    let mut theirs = files.to_vec();
    theirs.push(("red-b.md", "x"));
    let mut other = None;
    let one = t.w.task_with(
        "one",
        &[("crates/a/src/lib.rs", &a), ("red-a.md", "x")],
        |w, id| {
            passed(w, id, "tree", ALL);
            other = Some(w.task("two", &theirs));
        },
    );
    (t, one, other.unwrap())
}

/// Lands both and gives the words of the first run, which was both members'.
fn land_both(t: &World, one: TaskId, other: TaskId) -> Vec<String> {
    land(t, one);
    land(t, other);
    let ran = ran(&t.log);
    assert!(ran[0].starts_with("both "), "{ran:?}");
    ran
}

#[test]
fn another_members_change_that_reaches_a_passed_test_runs_it() {
    let b = changed(B, "fb");
    let (t, one, other) = two(&[("crates/b/src/lib.rs", &b)]);
    let ran = land_both(&t, one, other);
    assert_eq!(skipped(&ran[0]), ["a_one"], "{ran:?}\n{}", notes(&t.w));
}

#[test]
fn a_file_the_selection_cannot_place_runs_everything() {
    let (t, one, other) = two(&[("data.cfg", "x")]);
    let ran = land_both(&t, one, other);
    assert!(skipped(&ran[0]).is_empty(), "{ran:?}");
    let n = notes(&t.w);
    assert!(n.contains("could not leave out what members passed"), "{n}");
}

#[test]
fn a_change_that_runs_the_suite_whole_leaves_nothing_out() {
    let manifest = "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n# changed\n";
    let (t, one, other) = two(&[("Cargo.toml", manifest)]);
    let ran = land_both(&t, one, other);
    assert!(skipped(&ran[0]).is_empty(), "{ran:?}");
    let n = notes(&t.w);
    assert!(n.contains("`Cargo.toml` changed"), "{n}");
}

/// The other member's file is one the impact map sends to no cargo suite, or a doc: neither
/// starts a test.
fn starts_no_test(path: &str) {
    let (t, one, other) = two(&[(path, "x")]);
    let ran = land_both(&t, one, other);
    assert_eq!(
        skipped(&ran[0]),
        ["a_one", "a_two", "a_new"],
        "{ran:?}\n{}",
        notes(&t.w)
    );
}

#[test]
fn a_file_the_impact_map_sends_elsewhere_runs_nothing_again() {
    starts_no_test("assets/data.txt");
}

#[test]
fn a_doc_of_another_member_runs_nothing_again() {
    starts_no_test("NOTES.md");
}

#[test]
fn two_members_that_each_pass_a_test_and_break_it_together_turn_the_batch_red() {
    let t = world(2, "", "", json!([]));
    let a = changed(A, "fa");
    let b = changed(B, "fb");
    let mut other = None;
    let one = t.w.task_with(
        "one",
        &[
            ("crates/a/src/lib.rs", &a),
            ("red-a.md", "x"),
            ("named.cfg", "x"),
        ],
        |w, id| {
            passed(w, id, "tree", &["a_two"]);
            other = Some(w.task_with(
                "two",
                &[("crates/b/src/lib.rs", &b), ("red-b.md", "x")],
                |w, id| passed(w, id, "tree", &["a_two"]),
            ));
        },
    );
    let other = other.unwrap();
    wait_for_reporting(
        "one to be sent back, or both to land",
        240,
        || {
            t.w.sent_back(one).is_some()
                || t.w.sent_back(other).is_some()
                || (t.w.landed(one) && t.w.landed(other))
        },
        || format!("{}\n{:?}", notes(&t.w), ran(&t.log)),
    );
    assert!(
        !(t.w.landed(one) && t.w.landed(other)),
        "the batch landed green: {:?}",
        ran(&t.log)
    );
}

#[test]
fn a_probe_of_a_search_for_the_culprit_leaves_nothing_out() {
    let t = world(2, "", "", json!([]));
    let a = changed(A, "fa");
    let b = changed(B, "fb");
    let mut other = None;
    let one = t.w.task_with(
        "one",
        &[
            ("crates/a/src/lib.rs", &a),
            ("red-a.md", "x"),
            ("unnamed.cfg", "x"),
        ],
        |w, id| {
            passed(w, id, "tree", &["a_one"]);
            other = Some(w.task_with(
                "two",
                &[("crates/b/src/lib.rs", &b), ("red-b.md", "x")],
                |w, id| passed(w, id, "tree", &["b_one"]),
            ));
        },
    );
    let other = other.unwrap();
    wait_for_reporting(
        "a probe of one member alone",
        240,
        || {
            (t.w.sent_back(one).is_some() || t.w.sent_back(other).is_some())
                && ran(&t.log).iter().any(|l| l.starts_with("one "))
        },
        || format!("{}\n{:?}", notes(&t.w), ran(&t.log)),
    );
    let ran = ran(&t.log);
    let round = ran.iter().find(|l| l.starts_with("both ")).unwrap();
    assert!(round.contains("--skip a_one"), "{ran:?}");
    let probe = ran.iter().find(|l| l.starts_with("one ")).unwrap();
    assert!(!probe.contains("--skip"), "{ran:?}");
}

#[test]
fn what_a_fix_forward_commit_changes_is_run_again() {
    let fix = json!([{"sh": "git rm -q broken.md && sed -i.bak 's/pub fn fb() {}/pub fn fb() { let _x = 1; }/' crates/b/src/lib.rs && rm crates/b/src/lib.rs.bak \
        && git add -A && git -c user.name=Fix -c user.email=fix@fixture commit -sm 'Repair the batch'"}]);
    let t = world(
        1,
        "",
        "\n[on_red]\nladder = [\"rerun-failed\", \"fix\", \"bisect\"]\n",
        fix,
    );
    let a = changed(A, "fa");
    let task = t.w.task_with(
        "one",
        &[("crates/a/src/lib.rs", &a), ("broken.md", "x")],
        |w, id| passed(w, id, "tree", ALL),
    );
    land(&t, task);
    let ran = ran(&t.log);
    assert_eq!(skipped(&ran[0]), ["a_one", "a_two", "a_new"], "{ran:?}");
    // The fix changed code of b, which a_two runs, and is in no member.
    assert_eq!(
        skipped(ran.last().unwrap()),
        ["a_one"],
        "{ran:?}\n{}",
        notes(&t.w)
    );
}

#[test]
fn a_test_the_member_edited_and_passed_is_left_out_though_the_groups_force_it() {
    // "The batch's own tests run" holds against the groups, not against the member's pass.
    let groups = "\n[test_groups.fast]\nup_to_s = 1\nsteps = [\"develop\", \"testing\", \"landing\", \"nightly\"]\n\n\
                  [test_groups.slow]\nsteps = [\"nightly\"]\n";
    let t = world(1, groups, "", json!([]));
    let a = A.replace("fn a_one() {}", "fn a_one() { assert!(true) }");
    let task =
        t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |w, id| {
            passed(w, id, "tree", &["a_one"])
        });
    land(&t, task);
    let ran = ran(&t.log);
    assert_eq!(skipped(&ran[0]), ["a_one"], "{ran:?}\n{}", notes(&t.w));
}

#[test]
fn a_list_too_long_for_a_command_leaves_out_what_fits_and_says_so() {
    let names: Vec<String> = (0..1600)
        .map(|i| format!("a_long_{i:04}_{}", "x".repeat(60)))
        .collect();
    let many: String = names
        .iter()
        .map(|n| format!("#[test]\nfn {n}() {{}}\n\n"))
        .collect();
    let a = format!("{A}\n{many}");
    let landed = |t: &World| {
        let task =
            t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |w, id| {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                passed(w, id, "tree", &names)
            });
        land(t, task);
        (ran(&t.log), notes(&t.w))
    };
    // A command that carries the names holds only so many.
    let (ran_, n) = landed(&world(1, "", "", json!([])));
    let left = ran_[0].matches("--skip ").count();
    assert!(left > 500 && left < 1600, "{left}");
    assert!(
        n.contains(&format!(
            "{left} test(s) left out because a member already passed them; {} more a member \
             passed still run: the command would be too long",
            1600 - left
        )),
        "{n}"
    );
    // The shard script reads them from a file, so all of them are left out.
    let t = scripted_world("");
    let (ran_, n) = landed(&t);
    assert!(!ran_[0].contains("--skip "), "{}", ran_[0]);
    let (skip, leave) = list_file(&t.log);
    assert_eq!(skip, names);
    assert!(leave.is_empty(), "{leave:?}");
    assert!(
        n.contains("1600 test(s) left out because a member already passed them"),
        "{n}"
    );
    assert!(!n.contains("too long"), "{n}");
}

#[test]
fn the_list_file_keeps_what_the_test_groups_leave_out_apart_from_what_passed() {
    let groups =
        "\n[test_groups.fast]\nup_to_s = 1\nsteps = [\"develop\", \"testing\", \"landing\", \"nightly\"]\n\n\
                  [test_groups.slow]\nsteps = [\"nightly\"]\n";
    let t = scripted_world(groups);
    let times = [("a_one".to_string(), 10), ("a_two".to_string(), 100_000)];
    let now = mason_daemon::daemon::now_ms();
    t.w.d
        .store
        .record_test_times("scratch", "cargo", "local", &times, now)
        .unwrap();
    let a = changed(A, "fa");
    let task =
        t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |w, id| {
            passed(w, id, "tree", &["a_one"])
        });
    land(&t, task);
    let (skip, leave) = list_file(&t.log);
    assert_eq!(skip, ["a_one"], "{}", notes(&t.w));
    assert!(leave.contains(&"a_two".to_string()), "{leave:?}");
    assert!(!leave.contains(&"a_one".to_string()), "{leave:?}");
}

#[test]
fn a_list_that_cannot_be_read_runs_every_test() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let script = |name: &str, text: &str| {
        let path = root.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    // A cargo that "builds" one test executable, which prints what it is asked to run.
    let exe = script(
        "alpha",
        "#!/bin/sh\nif [ \"$1\" = --list ]; then printf 'a1: test\\nb1: test\\n'; exit 0; fi\n\
         for a in \"$@\"; do case $a in -*) ;; *) echo \"test $a ... ok\";; esac; done\n",
    );
    let artifact = json!({
        "reason": "compiler-artifact",
        "profile": {"test": true},
        "executable": exe,
        "manifest_path": root.join("Cargo.toml"),
        "package_id": "path+file:///x#pkg@0.1.0",
        "target": {"name": "alpha", "src_path": root.join("src/alpha.rs"), "kind": ["lib"]},
    });
    script("cargo", &format!("#!/bin/sh\necho '{artifact}'\n"));
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts");
    let path = format!("{}:{}", root.display(), std::env::var("PATH").unwrap());
    let list = root.join("list.json");
    let run = |py: &str, extra: &[&str]| {
        let mut c = std::process::Command::new("python3");
        for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("MASON_")) {
            c.env_remove(k);
        }
        let out = c
            .arg("-I")
            .arg(scripts.join(py))
            .args(extra)
            .args(["--", "cargo", "test", "--lib"])
            .current_dir(root)
            .env("PATH", &path)
            .env("MASON_RUN_JSON", &list)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{said}\n{out:?}");
        said
    };
    let ran = |said: &str| ["a1", "b1"].map(|n| said.contains(&format!("test {n} ... ok")));
    std::fs::write(&list, r#"{"skip": ["a1"], "leave": ["b1"]}"#).unwrap();
    assert_eq!(
        ran(&run("test-shard.py", &["--shard", "1"])),
        [false, false]
    );
    // nextest reads both keys of the file too.
    let plan = run("nextest-run.py", &["--plan"]);
    assert!(plan.contains("test(=a1) | test(=b1)"), "{plan}");
    for broken in [None, Some("{\"skip\": [\"a1\""), Some("[\"a1\"]")] {
        match broken {
            Some(text) => std::fs::write(&list, text).unwrap(),
            None => std::fs::remove_file(&list).unwrap(),
        }
        let said = run("test-shard.py", &["--shard", "1"]);
        assert_eq!(ran(&said), [true, true], "{broken:?}: {said}");
        let plan = run("nextest-run.py", &["--plan"]);
        assert!(!plan.contains("test(="), "{broken:?}: {plan}");
    }
}

/// A testing step that ended red or cut leaves its passes and no green tree of the member's.
#[test]
fn what_a_red_or_cut_testing_step_passed_is_not_run_again() {
    let (skip, n) = alone(|w, t| {
        passed_without_green(w, t, ALL);
    });
    assert_eq!(skip, ["a_one", "a_two", "a_new"], "{n}");
}

#[test]
fn a_name_that_failed_in_that_step_runs_again() {
    let (skip, n) = alone(|w, t| {
        let tree = passed_without_green(w, t, ALL);
        std::fs::write(seen_file(w, t), format!("{tree}\ta_two\n")).unwrap();
    });
    assert_eq!(skip, ["a_one", "a_new"], "{n}");
}

fn seen_file(w: &W, t: TaskId) -> PathBuf {
    w.d.cfg.task_dir(t.0).join("passes-seen")
}

/// Rows of the testing step's own run on the tree of `t`'s branch, and the note of that tree,
/// with no green test step. Gives the tree.
fn passed_without_green(w: &W, t: TaskId, names: &[&str]) -> String {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let def = w.d.current_def(pid);
    let hash = mason_daemon::suites::family_hash(&def, def.testing.suite("cargo").unwrap());
    let tree = rev(&w.s.repo, &format!("mason/scratch/t{}^{{tree}}", t.0));
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    let now = mason_daemon::daemon::now_ms();
    w.d.store
        .put_test_greens("scratch", &hash, &tree, "local-step", &names, t.0, now)
        .unwrap();
    std::fs::create_dir_all(w.d.cfg.task_dir(t.0)).unwrap();
    std::fs::write(seen_file(w, t), format!("{tree}\t\n")).unwrap();
    tree
}

const OVERLAP: &str = "member_passes = \"overlap\"\n";

/// One task that edits `a` and passed [`ALL`], with `files` besides and `seed` run before it is
/// admitted, under the overlap rule.
fn overlapping(files: &[(&str, &str)], seed: impl FnOnce(&W, TaskId)) -> (World, TaskId) {
    let t = world_with(OVERLAP, 1, "", "", json!([]));
    let a = changed(A, "fa");
    let mut all = vec![("crates/a/src/lib.rs", a.as_str())];
    all.extend_from_slice(files);
    let task = t.w.task_with("one", &all, |w, id| {
        passed(w, id, "tree", ALL);
        seed(w, id);
    });
    (t, task)
}

fn drift_b(w: &W) {
    w.s.push_files(&[("crates/b/src/lib.rs", &changed(B, "fb"))], "drift");
}

#[test]
fn overlap_rule_keeps_a_pass_when_the_base_moved_only_in_files_the_member_did_not_touch() {
    let (t, task) = overlapping(&[], |w, _| drift_b(w));
    land(&t, task);
    let ran = ran(&t.log);
    let n = notes(&t.w);
    assert_eq!(
        skipped(&ran[0]),
        ["a_one", "a_two", "a_new"],
        "{ran:?}\n{n}"
    );
    assert!(
        n.contains(
            "3 test(s) left out because a member already passed them (overlap rule: 0 file(s) \
             both sides changed)"
        ),
        "{n}"
    );
}

#[test]
fn overlap_rule_runs_the_tests_of_a_file_both_sides_changed() {
    // The member adds to the end of b, the base changes `fb` at its start: a clean merge.
    let theirs = format!("{B}\npub fn fc() {{}}\n");
    let (t, task) = overlapping(&[("crates/b/src/lib.rs", &theirs)], |w, _| drift_b(w));
    land(&t, task);
    let ran = ran(&t.log);
    let n = notes(&t.w);
    assert_eq!(skipped(&ran[0]), ["a_one"], "{ran:?}\n{n}");
    assert!(
        n.contains("overlap rule: 1 file(s) both sides changed"),
        "{n}"
    );
}

#[test]
fn overlap_rule_runs_the_tests_of_a_resolved_conflict() {
    // The second member and the base change the same line of b, which the first never touched.
    // The base's line stays, as the audit of a resolution asks.
    let resolved = "pub fn fb() { let _x = 1; }\\npub fn fc() {}\\n\\n#[test]\\nfn b_one() {}\\n";
    let resolver = format!(
        "{OVERLAP}resolver = \"printf '{resolved}' > crates/b/src/lib.rs && git add -A && \
         git -c user.name=R -c user.email=r@fixture commit -qm resolved\"\n"
    );
    let t = world_with(&resolver, 2, "", "", json!([]));
    let a = changed(A, "fa");
    let theirs = B.replace("pub fn fb() {}", "pub fn fb() { let _x = 2; }");
    let mut other = None;
    let one = t.w.task_with(
        "one",
        &[("crates/a/src/lib.rs", &a), ("red-a.md", "x")],
        |w, id| {
            passed(w, id, "tree", ALL);
            other = Some(w.task(
                "two",
                &[("crates/b/src/lib.rs", &theirs), ("red-b.md", "x")],
            ));
            drift_b(w);
        },
    );
    let ran = land_both(&t, one, other.unwrap());
    assert_eq!(skipped(&ran[0]), ["a_one"], "{ran:?}\n{}", notes(&t.w));
}

#[test]
fn overlap_rule_still_runs_reds_and_the_regression_set() {
    let (t, task) = overlapping(&[], |w, _| {
        w.s.push_files(
            &[(".mason/regression-tests.txt", "-p a --lib -- a_two # why\n")],
            "set",
        );
        drift_b(w);
        let now = mason_daemon::daemon::now_ms();
        w.d.store
            .ledger_seen_red("cargo", "a_one", "base", "0123456789abcdef", now)
            .unwrap();
    });
    land(&t, task);
    let ran = ran(&t.log);
    assert_eq!(skipped(&ran[0]), ["a_new"], "{ran:?}\n{}", notes(&t.w));
}

#[test]
fn the_default_rule_still_picks_over_every_changed_file() {
    let (skip, n) = alone(|w, t| {
        passed(w, t, "tree", ALL);
        drift_b(w);
    });
    assert_eq!(skip, ["a_one"], "{n}");
    assert!(!n.contains("overlap rule"), "{n}");
}

#[test]
fn a_batch_that_used_the_overlap_rule_gets_the_batch_tier_after_it_lands() {
    let (t, task) = overlapping(&[], |w, _| drift_b(w));
    land(&t, task);
    wait_for_reporting(
        "the post-land run of the whole suite",
        240,
        || ran(&t.log).iter().any(|l| l.ends_with(" whole")),
        || format!("{}\n{:?}", notes(&t.w), ran(&t.log)),
    );
    let n = notes(&t.w);
    assert!(n.contains("tests left out by the overlap rule"), "{n}");
}

const BOTH_OK: &str = "test a_one ... ok\ntest a_two ... ok\n";

/// One task that edits `a` in a world with the `regression` suite, its testing step having passed
/// the two tests of the set; `seed` runs once it exists.
fn with_regression(reg: Reg, ladder: &str, seed: impl FnOnce(&W, TaskId)) -> (World, TaskId) {
    let t = world_full("", 1, "", ladder, json!([]), Some(&reg), "run.sh");
    let a = changed(A, "fa");
    let task =
        t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |w, id| {
            passed(w, id, "tree", &["a_one", "a_two"]);
            seed(w, id);
        });
    (t, task)
}

/// A world whose cargo run is given the regression set to run first, and says `report` of it
/// (nothing when `None`). `hook` is shell the first cargo run sources.
fn with_first(report: Option<&str>, hook: Option<&str>) -> (World, TaskId) {
    let reg = Reg {
        out: BOTH_OK,
        fold: false,
    };
    let t = world_full("", 1, "", "", json!([]), Some(&reg), "test-shard.py");
    if let Some(r) = report {
        std::fs::write(t.log.with_extension("first"), r).unwrap();
    }
    if let Some(h) = hook {
        std::fs::write(t.log.with_extension("print"), "").unwrap();
        std::fs::write(t.log.with_extension("hook1"), h).unwrap();
    }
    let a = changed(A, "fa");
    let task =
        t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |_, _| {});
    (t, task)
}

const SET_PASSED: &str = r#"{"done":true,"passed":["a_one","a_two"],"failed":[],"missing":[]}"#;

/// The first run of the cargo suite.
fn first_cargo(t: &World) -> String {
    let ran = ran(&t.log);
    let found = ran.iter().find(|l| l.starts_with("one "));
    found
        .unwrap_or_else(|| panic!("{ran:?}\n{}", notes(&t.w)))
        .clone()
}

fn regression_runs(t: &World) -> usize {
    ran(&t.log).iter().filter(|l| *l == "reg").count()
}

#[test]
fn a_regression_test_the_regression_suite_passed_is_not_run_again_in_the_same_round() {
    let reg = Reg {
        out: BOTH_OK,
        fold: false,
    };
    let (t, task) = with_regression(reg, "", |_, _| {});
    land(&t, task);
    let n = notes(&t.w);
    assert_eq!(skipped(&first_cargo(&t)), ["a_one", "a_two"], "{n}");
    assert_eq!(regression_runs(&t), 1, "{:?}", ran(&t.log));
    assert!(
        n.contains(
            "2 regression test(s) not run again: the regression suite passed them on this tree"
        ),
        "{n}"
    );
    assert!(!n.contains("a member already passed"), "{n}");

    // Decision 4737: a cargo run through the shard script holds the set itself, and no stage
    // of its own runs.
    let (t, task) = with_first(Some(SET_PASSED), None);
    land(&t, task);
    let n = notes(&t.w);
    assert_eq!(regression_runs(&t), 0, "{:?}\n{n}", ran(&t.log));
    assert_eq!(ran(&t.log).len(), 1, "{:?}\n{n}", ran(&t.log));
    let list: Value =
        serde_json::from_str(&std::fs::read_to_string(t.log.with_extension("list")).unwrap())
            .unwrap();
    assert_eq!(list["first_lines"], json!(["-p a --lib -- a_one a_two"]));
    assert!(
        n.contains("regression: 2 test(s) passed as the first part of the cargo-workspace run"),
        "{n}"
    );
}

#[test]
fn a_regression_test_by_a_name_two_tests_hold_runs_in_the_cargo_suite() {
    let reg = Reg {
        out: BOTH_OK,
        fold: false,
    };
    let (t, task) = with_regression(reg, "", |w, _| {
        w.s.push_files(
            &[("crates/b/tests/twin.rs", "#[test]\nfn a_one() {}\n")],
            "a second a_one",
        );
    });
    land(&t, task);
    assert_eq!(skipped(&first_cargo(&t)), ["a_two"], "{}", notes(&t.w));
}

#[test]
fn a_regression_test_that_failed_or_was_cut_still_runs_in_the_cargo_suite() {
    // Not in what the suite ran, though the set names it and the member passed it.
    let reg = Reg {
        out: "test a_one ... ok\n",
        fold: false,
    };
    let (t, task) = with_regression(reg, "", |_, _| {});
    land(&t, task);
    assert_eq!(skipped(&first_cargo(&t)), ["a_one"], "{}", notes(&t.w));
    // A red run, by a failed test or stopped before its end, vouches for nothing.
    for out in [
        "test a_one ... ok\ntest a_two ... FAILED\n",
        "test a_one ... ok\ncut\n",
    ] {
        let (t, _) = with_regression(Reg { out, fold: false }, "", |_, _| {});
        wait_for_reporting(
            "the cargo suite to run",
            240,
            || ran(&t.log).iter().any(|l| l.starts_with("one ")),
            || format!("{}\n{:?}", notes(&t.w), ran(&t.log)),
        );
        assert!(
            skipped(&first_cargo(&t)).is_empty(),
            "{out:?}: {:?}",
            ran(&t.log)
        );
    }
    // A set the cargo run says too little of (a name that did not run, no report, a red the
    // run does not name) runs by itself after it.
    for report in [
        Some(r#"{"done":true,"passed":["a_one"],"missing":["-p a --lib: a_two"]}"#),
        None,
        Some(r#"{"done":true,"passed":["a_one"],"failed":["a_two"]}"#),
    ] {
        let (t, task) = with_first(report, None);
        land(&t, task);
        let ran = ran(&t.log);
        assert_eq!(
            regression_runs(&t),
            1,
            "{report:?}: {ran:?}\n{}",
            notes(&t.w)
        );
        assert_eq!(ran.last().map(String::as_str), Some("reg"), "{report:?}");
    }
    // A red of the set is rerun by the cargo run, by its name alone: passing there it passed,
    // and the set does not run again.
    let failed = r#"{"done":true,"passed":["a_one"],"failed":["a_two"]}"#;
    let (t, task) = with_first(Some(failed), Some("flaky=a_two\n"));
    land(&t, task);
    let n = notes(&t.w);
    assert_eq!(regression_runs(&t), 0, "{:?}\n{n}", ran(&t.log));
    assert!(
        n.contains("regression: 2 test(s) passed as the first part"),
        "{n}"
    );
}

#[test]
fn a_fold_between_the_two_runs_runs_the_regression_tests_again() {
    let reg = Reg {
        out: BOTH_OK,
        fold: true,
    };
    let (t, task) = with_regression(reg, "", |_, _| {});
    // The first cargo run is what is under test; how the batch ends is not.
    wait_for_reporting(
        "the cargo suite to run",
        90,
        || ran(&t.log).iter().any(|l| l.starts_with("one ")) || t.w.sent_back(task).is_some(),
        || format!("{}\n{:?}", notes(&t.w), ran(&t.log)),
    );
    assert_eq!(regression_runs(&t), 1, "{:?}", ran(&t.log));
    assert!(
        ran(&t.log).iter().any(|l| l == "folded"),
        "{:?}",
        ran(&t.log)
    );
    assert!(
        skipped(&first_cargo(&t)).is_empty(),
        "{:?}\n{}",
        ran(&t.log),
        notes(&t.w)
    );
}

#[test]
fn a_regression_test_runs_again_when_the_owner_asked_for_everything_or_the_run_is_forced() {
    use mason_core::testing_level::{KEY_LEVEL, KEY_OVERRIDE};
    let reg = || Reg {
        out: BOTH_OK,
        fold: false,
    };
    let (t, task) = with_regression(reg(), "", |w, id| {
        for (key, value) in [(KEY_LEVEL, "full"), (KEY_OVERRIDE, "true")] {
            w.d.store
                .set_task_override(id.0, key, value, "brian", 0)
                .unwrap();
        }
    });
    land(&t, task);
    assert!(skipped(&first_cargo(&t)).is_empty(), "{}", notes(&t.w));
    let every = "whole_every = { landings = 1, max_age = \"24h\" }\n";
    let (t, task) = with_regression(reg(), every, |_, _| {});
    land(&t, task);
    let n = notes(&t.w);
    assert!(n.contains("forced whole run"), "{n}");
    assert!(skipped(&first_cargo(&t)).is_empty(), "{n}");
}

/// Shell for a hook: the base gains a commit that writes `text` (no quotes) to `path`, and the
/// lint check of the folded tree is red, so that the batch starts a new round on the new tip.
fn base_moves(path: &str, text: &str) -> String {
    format!(
        "(export GIT_INDEX_FILE=\"$log.index\"; git fetch -q origin main && git read-tree FETCH_HEAD \
         && h=$(printf '%b' '{text}' | git hash-object -w --stdin) \
         && git update-index --add --cacheinfo 100644,$h,{path} \
         && c=$(git -c user.name=h -c user.email=h@fixture commit-tree $(git write-tree) -p FETCH_HEAD -m drift) \
         && git push -q origin $c:refs/heads/main && : > \"$log.lintred\")\n",
        text = text.replace('\n', "\\n")
    )
}

/// A batch of a member that edits `a` and one member for each of `others`, none with a pass of
/// its own. `hooks` gets the ids of the others and gives the hook of each run of the suite.
/// `level_full` asks everything for the first member.
fn rounds(
    others: &[&[(&str, &str)]],
    level_full: bool,
    hooks: impl FnOnce(&[TaskId]) -> Vec<String>,
) -> (World, TaskId) {
    use mason_core::testing_level::{KEY_LEVEL, KEY_OVERRIDE};
    let lint = "\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";
    let t = world(1 + others.len(), "", lint, json!([]));
    std::fs::write(t.log.with_extension("print"), "").unwrap();
    let a = changed(A, "fa");
    let task =
        t.w.task_with("one", &[("crates/a/src/lib.rs", &a)], |w, id| {
            let ids: Vec<TaskId> = others.iter().map(|files| w.task("other", files)).collect();
            for (n, hook) in hooks(&ids).into_iter().enumerate() {
                std::fs::write(t.log.with_extension(format!("hook{}", n + 1)), hook).unwrap();
            }
            if level_full {
                for (key, value) in [(KEY_LEVEL, "full"), (KEY_OVERRIDE, "true")] {
                    w.d.store
                        .set_task_override(id.0, key, value, "brian", 0)
                        .unwrap();
                }
            }
        });
    (t, task)
}

/// The words of the first run of each of the first `n` rounds, once the first member landed.
fn round_runs(t: &World, task: TaskId, n: usize) -> Vec<String> {
    land(t, task);
    let ran = ran(&t.log);
    assert!(ran.len() >= n, "{ran:?}\n{}", notes(&t.w));
    ran
}

const ASSET: &[(&str, &str)] = &[("assets/theirs.txt", "x")];

#[test]
fn a_new_round_leaves_out_what_the_last_round_passed_when_the_base_moved_elsewhere() {
    let (t, task) = rounds(&[ASSET], false, |_| vec![base_moves("moved.md", "x")]);
    let ran = round_runs(&t, task, 2);
    let n = notes(&t.w);
    assert!(skipped(&ran[0]).is_empty(), "{ran:?}\n{n}");
    assert_eq!(
        skipped(&ran[1]),
        ["a_one", "a_two", "a_new"],
        "{ran:?}\n{n}"
    );
    assert!(
        n.contains("test(s) left out because round 1 of this batch passed them"),
        "{n}"
    );
    assert!(!n.contains("a member already passed"), "{n}");
}

#[test]
fn a_new_round_runs_the_tests_of_a_file_the_base_changed_under_the_batch() {
    let (t, task) = rounds(&[ASSET], false, |_| {
        vec![base_moves("crates/b/src/lib.rs", &changed(B, "fb"))]
    });
    let ran = round_runs(&t, task, 2);
    // a_two runs the code of b that changed; a_new, which the map never measured, runs with
    // the pick of its binary.
    assert_eq!(skipped(&ran[1]), ["a_one"], "{ran:?}\n{}", notes(&t.w));
}

#[test]
fn a_test_red_in_an_earlier_round_runs_in_every_later_round() {
    // `a_two` fails once in round 1 and passes its rerun; round 2 passes it outright, and
    // nothing that moved since reaches it.
    let (t, task) = rounds(&[ASSET], false, |_| {
        vec![
            "flaky=a_two\n".to_string() + &base_moves("moved.md", "x"),
            base_moves("again.md", "x"),
        ]
    });
    let ran = round_runs(&t, task, 3);
    let n = notes(&t.w);
    for later in &ran[1..3] {
        assert!(!skipped(later).contains(&"a_two"), "{ran:?}\n{n}");
        assert!(skipped(later).contains(&"a_one"), "{ran:?}\n{n}");
    }
}

#[test]
fn a_round_after_a_member_left_runs_what_that_member_changed() {
    let b = changed(B, "fb");
    let theirs: &[(&str, &str)] = &[("crates/b/src/lib.rs", &b)];
    let mut other = None;
    let (t, task) = rounds(&[theirs], false, |ids| {
        other = Some(ids[0]);
        // The batch can start before `rounds` returns, so the first run itself holds lint,
        // before `lintred` is there for lint to find.
        vec![": > \"$log.hold\"\n".to_string() + &base_moves("moved.md", "x")]
    });
    // The member is canceled while the lint check of the folded tree is held.
    wait_for_reporting(
        "the lint check after the base moved",
        240,
        || t.log.with_extension("waiting").exists(),
        || format!("{}\n{:?}", notes(&t.w), ran(&t.log)),
    );
    t.w.d
        .emit(mason_core::EventKind::Canceled {
            task: other.unwrap(),
            delete_branch: false,
        })
        .unwrap();
    std::fs::remove_file(t.log.with_extension("hold")).unwrap();
    let ran = round_runs(&t, task, 2);
    let n = notes(&t.w);
    assert!(!t.w.landed(other.unwrap()), "{n}");
    assert_eq!(skipped(ran.last().unwrap()), ["a_one"], "{ran:?}\n{n}");
}

#[test]
fn a_full_level_batch_leaves_nothing_out_in_a_later_round() {
    let (t, task) = rounds(&[ASSET], true, |_| vec![base_moves("moved.md", "x")]);
    let ran = round_runs(&t, task, 2);
    let n = notes(&t.w);
    assert!(skipped(&ran[1]).is_empty(), "{ran:?}\n{n}");
    assert!(!n.contains("of this batch passed them"), "{n}");
}
