// SPDX-License-Identifier: GPL-3.0-or-later

//! When develop moves under a batch that is landing, the batch is folded with it and only linted
//! and built again; the suites are not run again, and each landed task owes them to the
//! scheduled full test. A sub-batch of a split also runs the red test(s) again on the folded
//! tree, and is held back when they are red on the new base.
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support::lw::{self, W};
use crate::support::*;
use mason_core::*;
use mason_daemon::suites::OWED_TO_FULL_TEST;

/// What the narrowed suite `cargo` runs: it writes the words it was run with to the log and is
/// red, naming `redtest`, while a file `red.cargo` is anywhere in the tree.
const NARROW: &str = r##"#!/bin/sh
log="$1"; shift
echo "$*" >> "$log"
echo "# args: $*"
red="$(find . -name red.cargo -not -path "./.git/*" | head -1)"
echo "1..1"
if [ -n "$red" ]; then echo "not ok 1 - redtest"; exit 1; fi
echo "ok 1 - redtest"
"##;

/// The lint: it logs each run, and its second run (the first sub-batch's finish, after the
/// split's probes) holds while `<log>.hold` exists, saying so in `<log>.entered`.
const LINT: &str = r##"#!/bin/sh
log="$1"
echo lint >> "$log"
n="$(grep -c '^lint$' "$log")"
if [ "$n" = 2 ]; then
  i=0
  while [ -f "$log.hold" ] && [ "$i" -lt 1500 ]; do touch "$log.entered"; sleep 0.2; i=$((i + 1)); done
fi
echo "1..1"
echo "ok 1 - lint"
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
command = "sh narrow.sh {log} whole"
dev_command = "sh narrow.sh {log} {{tests_for_change}}"
rerun = "sh narrow.sh {log} rerun {{tests}}"
parser = "tap"
min_tests = 1
level = "unit"

[suite.lint]
command = "sh lint.sh {log}"
parser = "tap"
min_tests = 1
level = "unit"
"#,
        log = log.display()
    )
}

/// A project of three crates; a batch forms when it holds three tasks, and has a lint tier and
/// a full-test schedule behind its narrowed batch tier.
fn world(log: &std::path::Path) -> W {
    let def = definition(log);
    let landing = "window = \"60s\"\nmax_size = 3\n[[tier]]\nname = \"batch\"\nsuites = [\"cargo\"]\nnarrow = true\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n";
    let manifest =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    let (a, b, c) = (manifest("a"), manifest("b"), manifest("c"));
    lw::world_with(
        landing,
        &|_| {
            "[schedule.nightly]\nkind = \"ci\"\nworkflow = \"full.yml\"\nrun_name = \"Full\"\nwhen_quiet = \"240h\"\n"
                .to_string()
        },
        &[
            (".mason/mason.toml", &def),
            ("narrow.sh", NARROW),
            ("lint.sh", LINT),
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

fn three(w: &W) -> [TaskId; 3] {
    let t1 = w.task("one", &[("crates/a/src/lib.rs", "pub fn one() {}\n")]);
    let t2 = w.task(
        "two",
        &[
            ("crates/b/src/lib.rs", "pub fn two() {}\n"),
            ("crates/b/red.cargo", "boom"),
        ],
    );
    let t3 = w.task("three", &[("crates/c/src/lib.rs", "pub fn three() {}\n")]);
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

/// The logs of the first batch's runs, by file name.
fn batch_logs(w: &W) -> Vec<(String, String)> {
    let id =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .map(|b| b.id)
            .min()
            .unwrap();
    let dir =
        w.d.cfg
            .task_dir(0)
            .parent()
            .unwrap()
            .join("batches")
            .join(id.to_string());
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.ends_with(".log") {
            out.push((n, std::fs::read_to_string(e.path()).unwrap_or_default()));
        }
    }
    out.sort();
    out
}

fn debts_of(w: &W, ids: &[TaskId]) -> Vec<mason_store::DebtRow> {
    ids.iter()
        .flat_map(|t| w.d.store.debts(Some(t.0), false).unwrap())
        .collect()
}

#[test]
fn a_sub_batch_whose_base_moved_while_it_finished_lands_after_lint_build_and_the_red_test_and_owes_the_suite(
) {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let hold = dir.path().join("ran.hold");
    std::fs::write(&hold, "").unwrap();
    let w = world(&log);
    let ids = three(&w);
    let report = || {
        format!(
            "notes:\n{}\nruns:\n{}",
            notes(&w),
            std::fs::read_to_string(&log).unwrap_or_default()
        )
    };
    // The first sub-batch's finish is at its lint, after the split's probes.
    wait_for_reporting(
        "the first sub-batch to be at its lint",
        240,
        || dir.path().join("ran.entered").exists(),
        report,
    );
    // The base moves in a file the suite reads, then the finish goes on.
    w.s.push_files(
        &[("crates/c/src/moved.rs", "pub fn moved() {}\n")],
        "the base moves",
    );
    std::fs::remove_file(&hold).unwrap();
    wait_for_reporting(
        "the innocent two to land",
        240,
        || w.landed(ids[0]) && w.landed(ids[2]),
        report,
    );
    wait_for_reporting(
        "the culprit to go back",
        60,
        || w.sent_back(ids[1]).is_some(),
        report,
    );
    assert!(w.on_main("crates/c/src/moved.rs") && !w.on_main("crates/b/red.cargo"));
    let n = notes(&w);
    assert!(
        n.contains("did not run again; owed to the scheduled full test"),
        "{n}"
    );
    // No whole run of the suite after the fold: the red test(s) were all that ran again.
    let runs = std::fs::read_to_string(&log).unwrap();
    assert!(!runs.lines().any(|l| l == "whole"), "{runs}");
    let logs = batch_logs(&w);
    assert!(
        logs.iter()
            .any(|(n, t)| n.contains("early-fold-r") && t.contains("# args: rerun")),
        "the red test(s) did not run again on the folded tree: {:?}",
        logs.iter().map(|(n, _)| n).collect::<Vec<_>>()
    );
    // The landed task owes the suite to the scheduled full test, and landing does not pay it.
    let owed: Vec<_> = debts_of(&w, &[ids[0], ids[2]])
        .into_iter()
        .filter(|r| r.scope == "suite:cargo" && r.reason.starts_with(OWED_TO_FULL_TEST))
        .collect();
    assert!(!owed.is_empty(), "{:?}", debts_of(&w, &ids));
    assert!(owed.iter().all(|r| r.status == "open"), "{owed:?}");
}

#[test]
fn a_sub_batch_is_held_back_when_the_red_test_is_red_on_the_moved_base() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let hold = dir.path().join("ran.hold");
    std::fs::write(&hold, "").unwrap();
    let w = world(&log);
    let _ids = three(&w);
    let report = || {
        format!(
            "notes:\n{}\nruns:\n{}",
            notes(&w),
            std::fs::read_to_string(&log).unwrap_or_default()
        )
    };
    wait_for_reporting(
        "the first sub-batch to be at its lint",
        240,
        || dir.path().join("ran.entered").exists(),
        report,
    );
    // The new base is red on the red test itself: nothing that folds it in may land.
    w.s.push_files(&[("crates/c/red.cargo", "boom")], "the base goes red");
    std::fs::remove_file(&hold).unwrap();
    wait_for_reporting(
        "the sub-batch to be held back",
        240,
        || notes(&w).contains("red on the red test(s) again after the base moved"),
        report,
    );
    assert!(!w.on_main("crates/b/red.cargo"));
}

#[test]
fn a_verified_batch_whose_base_moves_on_a_file_it_touches_is_built_not_tested_again_and_owes_the_suite(
) {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let gate = dir.path().join("gate");
    std::fs::write(&gate, "").unwrap();
    let checks = format!(
        "#!/bin/sh\necho \"check $1\" >> {}\nexec sh real-checks.sh \"$@\"\n",
        log.display()
    );
    let build = format!(
        "#!/bin/sh\necho \"build $1\" >> {}\necho \"built $1\"\n",
        log.display()
    );
    let w = lw::world_built_extra(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n",
        "[schedule.nightly]\nkind = \"suites\"\nsuites = [\"alpha\"]\nwhen_quiet = \"240h\"\n",
        &[
            ("checks.sh", &checks),
            ("real-checks.sh", lw::CHECKS),
            ("build.sh", &build),
        ],
        false,
    );
    let t = w.task(
        "moves",
        &[("a/x.txt", "1"), ("a/gate.alpha", gate.to_str().unwrap())],
    );
    // The suite is running over the batch; the base moves in a file it covers.
    wait_for("the suite to be running", 240, || {
        dir.path().join("gate.entered").exists()
    });
    w.s.push_files(&[("a/other.txt", "o")], "the base moves");
    std::fs::remove_file(&gate).unwrap();
    wait_for("the batch to land", 240, || w.landed(t));
    assert!(w.on_main("a/x.txt") && w.on_main("a/other.txt"));
    // The owed suite is not an owner's skip: no run of it is queued on the new tip. The note
    // is written before any member has its verdict.
    let n = notes(&w);
    assert!(!n.contains("untested check"), "{n}");
    let runs = std::fs::read_to_string(&log).unwrap();
    let count = |what: &str| runs.lines().filter(|l| *l == what).count();
    assert_eq!(count("check alpha"), 1, "the suite ran again:\n{runs}");
    assert!(
        count("build alpha") >= 1
            && batch_logs(&w)
                .iter()
                .any(|(n, _)| n.contains("fold-floor-alpha")),
        "the folded tree was not built:\n{runs}\nnotes: {}\nlogs: {:?}",
        notes(&w),
        batch_logs(&w)
            .iter()
            .map(|(n, _)| n.clone())
            .collect::<Vec<_>>()
    );
    let owed: Vec<_> = debts_of(&w, &[t])
        .into_iter()
        .filter(|r| r.scope == "suite:alpha" && r.reason.starts_with(OWED_TO_FULL_TEST))
        .collect();
    assert_eq!(owed.len(), 1, "{:?}", debts_of(&w, &[t]));
    assert_eq!(owed[0].status, "open");
}

/// The build of the floor, logging each run over the folded tree (the one with `a/other.txt`)
/// and red there, as the lint is, while its count in `<dir>/<what>.reds` lasts.
const FLAKY: &str = r##"#!/bin/sh
dir="$1"; what="$2"; suite="$3"
if [ -f a/other.txt ]; then
  echo "$what $suite folded" >> "$dir/ran"
  left="$(cat "$dir/$what.reds" 2>/dev/null || echo 0)"
  if [ "$left" -gt 0 ]; then
    echo $((left - 1)) > "$dir/$what.reds"
    echo "Compiling $suite"
    echo "error: crate bitflags required to be available in rlib format"
    echo "1..1"; echo "not ok 1 - $suite"
    exit 101
  fi
fi
[ "$what" = build ] && echo "built $suite" && exit 0
echo "$what $suite" >> "$dir/ran"
exec sh real-checks.sh "$suite"
"##;

struct Folded {
    note: String,
    runs: String,
}

impl Folded {
    fn count(&self, line: &str) -> usize {
        self.runs.lines().filter(|l| *l == line).count()
    }
}

/// One task lands over a base that moved while its suite ran. Over the folded tree, `what`
/// (`build`: the floor's; `check`: the lint's, the first check to run there) is red the first
/// `reds` times.
fn fold_with_reds(what: &str, reds: u32) -> Folded {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().display();
    let gate = dir.path().join("gate");
    std::fs::write(&gate, "").unwrap();
    let build = format!("#!/bin/sh\nexec sh flaky.sh {at} build \"$1\"\n");
    let checks = format!(
        "#!/bin/sh\ncase \"$1\" in lint|alpha) exec sh flaky.sh {at} check \"$1\";; esac\nexec sh real-checks.sh \"$1\"\n"
    );
    let w = lw::world_built_extra(
        "window = \"1s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n[[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n",
        "[schedule.nightly]\nkind = \"suites\"\nsuites = [\"alpha\"]\nwhen_quiet = \"240h\"\n",
        &[
            ("checks.sh", &checks),
            ("real-checks.sh", lw::CHECKS),
            ("build.sh", &build),
            ("flaky.sh", FLAKY),
        ],
        false,
    );
    let t = w.task(
        "moves",
        &[("a/x.txt", "1"), ("a/gate.alpha", gate.to_str().unwrap())],
    );
    wait_for("the suite to be running", 240, || {
        dir.path().join("gate.entered").exists()
    });
    std::fs::write(dir.path().join(format!("{what}.reds")), reds.to_string()).unwrap();
    w.s.push_files(&[("a/other.txt", "o")], "the base moves");
    std::fs::remove_file(&gate).unwrap();
    wait_for_reporting("the batch to land", 240, || w.landed(t), || notes(&w));
    assert!(w.on_main("a/x.txt") && w.on_main("a/other.txt"));
    Folded {
        note: notes(&w),
        runs: std::fs::read_to_string(dir.path().join("ran")).unwrap_or_default(),
    }
}

#[test]
fn a_fold_floor_that_fails_once_is_built_again_and_lands_without_a_new_round() {
    let f = fold_with_reds("build", 1);
    // One round: the suite ran once, and the folded tree was built twice.
    assert_eq!(f.count("check alpha"), 1, "a new round ran:\n{}", f.runs);
    assert_eq!(f.count("build alpha folded"), 2, "{}", f.runs);
    assert!(
        f.note.contains("failed and passed on a retry")
            && f.note.contains("error: crate bitflags required"),
        "{}",
        f.note
    );
}

#[test]
fn a_fold_floor_that_fails_twice_verifies_a_new_round() {
    let f = fold_with_reds("build", 2);
    assert_eq!(f.count("check alpha"), 2, "{}", f.runs);
    // The fold's floor, its one retry, and the new round's build before its suite.
    assert_eq!(f.count("build alpha folded"), 3, "{}", f.runs);
    assert!(!f.note.contains("passed on a retry"), "{}", f.note);
}

#[test]
fn a_lint_red_in_a_fold_is_not_retried() {
    // A retry of the lint would pass and land the first round's result.
    let f = fold_with_reds("check", 1);
    assert_eq!(f.count("check alpha"), 2, "{}", f.runs);
}
