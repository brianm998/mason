// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Test groups (`docs/test-groups.md`): what `run_check` and the test step run of their pick.
//!
//! The suites' commands are a script that writes its arguments down and prints one passing test
//! line, so what a step would have run is read from the arguments.

use crate::support;
use mason_core::testing_level::{KEY_LEVEL, KEY_OVERRIDE};
use mason_core::*;
use mason_daemon::ci_schedule::run_suites;
use mason_daemon::http::render_logs;
use mason_daemon::suites::{
    family_hash, record_check_evidence, DEVELOP_KIND, GREEN_KIND, LOCAL_STEP_KIND,
};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::*;

const GROUPS: &str = r#"
[test_groups.fast]
up_to_s = 1
steps = ["develop", "testing", "nightly"]

[test_groups.medium]
up_to_s = 20
steps = ["testing", "nightly"]

[test_groups.slow]
steps = ["nightly"]
"#;

/// `$1` is the log, `$2` what ran the script. With a `silent` file in the tree a run that leaves
/// tests out prints no test line. A file
/// beside the log marks: `fail-twice`, the second check is red; `red-once`, the first is; `mutate`,
/// a check writes into the worktree while it runs.
const RUN: &str = r##"log="$1"; who="$2"; shift 2
echo "$who $*" >> "$log"
if [ "$who" = step ] && [ -e "$log.red-once" ] && [ ! -e "$log.red" ]; then
  touch "$log.red"; echo "test tests::quick ... FAILED"; exit 1
fi
if [ "$who" = step ]; then
  if [ -e "$log.stray" ]; then echo x >> stray.txt; fi
  if [ -e "$log.tidy" ]; then git show HEAD:.mason/smoke-tests.txt > .mason/smoke-tests.txt; fi
  if [ -e "$log.move" ]; then git -c user.name=t -c user.email=t@t commit -q --allow-empty -m moved; fi
fi
if [ "$who" = unit ]; then
  if [ -e "$log.mutate" ]; then echo x >> during.txt; fi
    if [ -e "$log.fail-twice" ]; then
    if [ -e "$log.once" ]; then echo "test tests::quick ... FAILED"; exit 1; fi
    touch "$log.once"
  fi
fi
case "$*" in *--skip*) if [ -e silent ]; then exit 0; fi ;; esac
if [ "$who" = whole ]; then echo "test tests::quick ... ok <30.000s>"; else echo "test tests::quick ... ok"; fi
"##;

fn definition(dir: &Path) -> String {
    let log = dir.join("ran").display().to_string();
    let parser = r#"parser = "regex"
pass_regex = '^test (.+) \.\.\. ok(?: <[0-9.]+s>)?$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1"#;
    format!(
        r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["cargo-workspace"]
uses = {{ compile = 1 }}
on_red = "develop"
max_rounds = 3
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.cargo-workspace]
command = "sh run.sh {log} whole"
dev_command = "sh run.sh {log} step {{tests_for_change}}"
rerun = "sh run.sh {log} named {{tests}}"
narrow_packages = true
{parser}
level = "unit"

[suite.cargo-unit]
check = "unit"
command = "sh run.sh {log} unit-whole"
dev_command = "sh run.sh {log} unit {{tests_for_change}}"
rerun = "sh run.sh {log} named {{tests}}"
{parser}
level = "check"

[binding.unit]
when = ["development", "test_step"]

[impact]
"crates/**" = ["cargo-workspace", "cargo-unit"]
"#
    )
}

const LIB: &str = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn quick() {}\n\n    #[test]\n    fn slow() {}\n\n    #[test]\n    fn unmeasured() {}\n}\n";

struct Fx {
    s: Scratch,
    d: Arc<Daemon>,
    t: TaskId,
    dir: tempfile::TempDir,
    def: mason_definition::Definition,
}

#[derive(Default)]
struct Setup<'a> {
    /// No `[test_groups]` in the registration file.
    no_groups: bool,
    /// More of the registration file, after the groups.
    registration: &'a str,
    /// Recorded times of suite `full` and `cargo-workspace`; `None`: quick and slow.
    times: Option<&'a [(&'a str, u64)]>,
    /// The task's shell edit, run in its worktree.
    edit: Option<&'a str>,
    /// `run_check` calls the agent makes.
    checks: &'a [Value],
    /// Task overrides, set before the agent commits.
    overrides: &'a [(&'a str, &'a str)],
    /// The library's source, instead of three small tests.
    lib: Option<&'a str>,
    /// The agent commits after its checks, with this shell edit first.
    commit_after: Option<&'a str>,
    /// A shell edit after the commit, hidden from the submit's `git status`.
    leftover: Option<&'a str>,
    /// A test the ledger holds as known red before the task runs.
    known_red: Option<&'a str>,
    /// An open `tests:level` debt of the task.
    level_debt: bool,
    /// What the script is to do ([`RUN`]).
    mark: Option<&'a str>,
    /// The submit gate runs the step's suite.
    gate: bool,
    /// The smoke set the project holds.
    smoke: Option<&'a str>,
    /// Tests recorded red for the task's `full` suite.
    reds: &'a [&'a str],
    /// Tests that already passed on the committed tree, on a node, before the step runs.
    green: &'a [&'a str],
}

fn start(setup: Setup<'_>) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let go: PathBuf = dir.path().join("go");
    let edit = setup.edit.unwrap_or("echo '// x' >> crates/pk/src/lib.rs");
    let tree = dir.path().join("tree");
    let ready: PathBuf = dir.path().join("ready");
    let commit = "git add -A && git -c user.name=t -c user.email=t@t commit -qm change";
    let now = if setup.commit_after.is_some() {
        "true"
    } else {
        commit
    };
    let wait = format!(
        "while [ ! -e {go} ]; do sleep 0.1; done && {edit} && {now} && git rev-parse 'HEAD^{{tree}}' > {tree}.part && mv {tree}.part {tree} && while [ ! -e {ready} ]; do sleep 0.1; done",
        go = go.display(),
        tree = tree.display(),
        ready = ready.display(),
    );
    let mut turns = vec![json!({"sh": wait})];
    turns.extend(
        setup
            .checks
            .iter()
            .map(|a| json!({"call": {"tool": "run_check", "args": a}})),
    );
    if let Some(after) = setup.commit_after {
        turns.push(json!({"sh": format!("{after} && {commit}")}));
    }
    if let Some(left) = setup.leftover {
        turns.push(json!({"sh": left}));
    }
    turns.push(
        json!({"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}),
    );
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [Value::Array(turns)]}}),
    );
    if !setup.no_groups {
        s.write_project(
            "scratch",
            "true",
            &format!("{GROUPS}{}", setup.registration),
        );
    }
    let mut def = definition(dir.path());
    if setup.gate {
        def = def.replace(
            "[step.develop]\n",
            "[step.develop]\nsubmit_gate = true\nsubmit_gate_suites = [\"cargo-workspace\"]\n",
        );
    }
    let manifest = "[package]\nname = \"pk\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    s.push_files(
        &[
            (".mason/mason.toml", &def),
            ("run.sh", RUN),
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/pk\"]\nresolver = \"2\"\n",
            ),
            ("crates/pk/Cargo.toml", manifest),
            ("crates/pk/src/lib.rs", setup.lib.unwrap_or(LIB)),
            (".gitignore", "Cargo.lock\ntarget\n"),
            (".mason/smoke-tests.txt", setup.smoke.unwrap_or("")),
        ],
        "project setup",
    );
    let d = s.start();
    let parsed = mason_definition::parse(&def).unwrap_or_else(|p| panic!("{p:?}"));
    let times: Vec<(String, u64)> = setup
        .times
        .unwrap_or(&[("tests::quick", 100), ("tests::slow", 60_000)])
        .iter()
        .map(|(n, ms)| (n.to_string(), *ms))
        .collect();
    if let Some(m) = setup.mark {
        std::fs::write(dir.path().join(format!("ran.{m}")), "").unwrap();
    }
    let now = mason_daemon::daemon::now_ms();
    d.store
        .record_test_times("scratch", "cargo-workspace", "local", &times, now)
        .unwrap();
    let t = file_task_as(
        &d,
        "Groups",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    if let Some(test) = setup.known_red {
        mason_daemon::knownred::add(&d.store, "cargo-workspace", test, "task #9");
    }
    if setup.level_debt {
        d.store
            .add_debt(
                t.0,
                "scratch",
                mason_daemon::suites::LEVEL_TESTS,
                "level",
                "mason",
                true,
                0,
            )
            .unwrap();
    }
    for (k, v) in setup.overrides {
        d.store.set_task_override(t.0, k, v, "brian", 0).unwrap();
    }
    if !setup.reds.is_empty() {
        let reds: Vec<String> = setup.reds.iter().map(|r| r.to_string()).collect();
        d.store
            .put_task_step_red(t.0, "cargo-workspace", &reds)
            .unwrap();
    }
    std::fs::write(&go, "").unwrap();
    for _ in 0..1200 {
        if tree.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !setup.green.is_empty() {
        let log: String = setup
            .green
            .iter()
            .map(|t| format!("test {t} ... ok\n"))
            .collect();
        assert!(record_check_evidence(
            &d.store,
            "scratch",
            &parsed,
            parsed.testing.suite("cargo-workspace").unwrap(),
            t.0,
            std::fs::read_to_string(&tree).unwrap().trim(),
            "node-run",
            "node-1",
            true,
            &log,
            &[],
            &[],
            false,
            dir.path(),
        ));
    }
    std::fs::write(&ready, "").unwrap();
    let def = parsed;
    Fx { s, d, t, dir, def }
}

impl Fx {
    fn landed(&self) -> &Self {
        wait_state(&self.d, self.t, State::Landed, 180);
        self
    }

    fn logs(&self) -> String {
        render_logs(&self.d, self.t.0)
    }

    /// What the test step noted of its suites.
    fn notes(&self) -> String {
        std::fs::read_to_string(self.d.cfg.task_dir(self.t.0).join("test-notes.txt")).unwrap()
    }

    /// The key of the cargo suites' per-test rows.
    fn family(&self) -> String {
        family_hash(
            &self.def,
            self.def.testing.suite("cargo-workspace").unwrap(),
        )
    }

    /// The names a check run on this Mac left for the testing step, on the tree submitted.
    fn develop_passes(&self) -> Vec<String> {
        let tree = std::fs::read_to_string(self.dir.path().join("tree")).unwrap();
        let trees = self
            .d
            .store
            .green_trees("scratch", &self.family(), DEVELOP_KIND, 10)
            .unwrap();
        let tree = trees.first().cloned().unwrap_or(tree);
        self.d
            .store
            .credited_all("scratch", &self.family(), tree.trim(), DEVELOP_KIND)
            .unwrap()
            .into_iter()
            .collect()
    }

    /// The names the testing step's run on this Mac left for landing, on any tree.
    fn local_passes(&self) -> Vec<String> {
        let trees = self
            .d
            .store
            .green_trees("scratch", &self.family(), LOCAL_STEP_KIND, 10)
            .unwrap();
        trees
            .iter()
            .flat_map(|tree| {
                self.d
                    .store
                    .credited_all("scratch", &self.family(), tree, LOCAL_STEP_KIND)
                    .unwrap()
            })
            .collect()
    }

    /// Whether the testing step ran `tests::quick`.
    fn step_runs_quick(&self) -> bool {
        let step = self.runs("step");
        assert!(!step.is_empty(), "{}", self.logs());
        runs_it(step.last().unwrap(), "tests::quick")
    }

    /// The argument lines of the runs made by `who` (`unit`, `step`, `whole`).
    fn runs(&self, who: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("ran"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.strip_prefix(who)?.strip_prefix(' '))
            .map(str::to_string)
            .collect()
    }
}

fn skips(line: &str, test: &str) -> bool {
    line.split("--skip ")
        .skip(1)
        .any(|p| p.split_whitespace().next() == Some(test))
}

/// Whether a command line runs `test` of the library.
fn runs_it(line: &str, test: &str) -> bool {
    if line.contains("--exact") {
        line.split_whitespace().any(|w| w == test)
    } else {
        !skips(line, test)
    }
}

#[test]
fn a_develop_check_runs_the_develop_group_and_the_tests_the_change_adds() {
    let fx = start(Setup {
        // The change adds a test and edits an unmeasured one.
        edit: Some(
            r"sed -i.bak 's/fn unmeasured() {}/fn unmeasured() { assert!(true); }/' crates/pk/src/lib.rs && rm crates/pk/src/lib.rs.bak && printf '#[cfg(test)]\nmod added {\n    #[test]\n    fn brand_new() {}\n}\n' >> crates/pk/src/lib.rs",
        ),
        checks: &[json!({"name": "unit"})],
        ..Default::default()
    });
    fx.landed();
    let unit = fx.runs("unit");
    assert_eq!(unit.len(), 1, "{unit:?}\n{}", fx.logs());
    for (test, run) in [
        ("tests::quick", true),
        ("added::brand_new", true),
        ("tests::slow", false),
        ("tests::unmeasured", true),
    ] {
        assert_eq!(runs_it(&unit[0], test), run, "{test}: {}", unit[0]);
    }
    let logs = fx.logs();
    assert!(
        logs.contains("test groups: 1 of 4 picked tests left out (slow 1)"),
        "{logs}"
    );
}

#[test]
fn a_develop_check_with_nothing_in_its_groups_runs_nothing_and_says_so() {
    let fx = start(Setup {
        times: Some(&[
            ("tests::quick", 60_000),
            ("tests::slow", 60_000),
            ("tests::unmeasured", 60_000),
        ]),
        checks: &[json!({"name": "unit"})],
        ..Default::default()
    });
    fx.landed();
    assert!(fx.runs("unit").is_empty(), "{:?}", fx.runs("unit"));
    assert!(fx.runs("unit-whole").is_empty());
    let logs = fx.logs();
    assert!(
        logs.contains("cargo-unit: not run, nothing in this step's groups"),
        "{logs}"
    );
    // The test step too: not a pass of those tests, and not the whole suite instead.
    assert!(fx.runs("step").is_empty(), "{:?}", fx.runs("step"));
    assert!(fx.runs("whole").is_empty(), "{:?}", fx.runs("whole"));
}

#[test]
fn a_project_without_groups_runs_the_commands_it_ran_before() {
    let fx = start(Setup {
        no_groups: true,
        checks: &[json!({"name": "unit"})],
        ..Default::default()
    });
    fx.landed();
    assert_eq!(fx.runs("unit"), ["-p pk --lib"], "{}", fx.logs());
    assert_eq!(fx.runs("step"), ["-p pk --lib"], "{}", fx.logs());
}

#[test]
fn the_test_step_leaves_out_other_groups_and_records_no_whole_run() {
    let fx = start(Setup::default());
    fx.landed();
    let step = fx.runs("step");
    assert_eq!(step, ["-p pk --lib -- --skip tests::slow"], "{}", fx.logs());
    let notes = fx.notes();
    assert!(
        notes.contains("test groups: 1 of 3 picked tests left out (slow 1)"),
        "{notes}"
    );
    // A run that left a test out is no whole run.
    let greens =
        fx.d.store
            .suite_green_bases("scratch", "cargo-workspace")
            .unwrap();
    assert!(greens.is_empty(), "{greens:?}");
}

#[test]
fn the_smoke_set_runs_whatever_the_groups_of_its_tests() {
    let fx = start(Setup {
        times: Some(&[("tests::slow", 60_000), ("tests::quick", 100)]),
        smoke: Some("-p pk --lib -- tests::slow\n"),
        ..Default::default()
    });
    fx.landed();
    let step = fx.runs("step");
    assert!(
        step.iter().any(|l| l == "-p pk --lib -- tests::slow"),
        "{step:?}\n{}",
        fx.logs()
    );
    assert!(step.iter().any(|l| skips(l, "tests::slow")), "{step:?}");
}

#[test]
fn a_level_widened_to_full_is_filtered_and_only_an_override_runs_everything() {
    let fx = start(Setup {
        // A migration has no measured pick, so the level is whole in the test step (4060).
        edit: Some("echo '// x' > crates/pk/src/migrations.rs"),
        overrides: &[(KEY_LEVEL, "full")],
        ..Default::default()
    });
    fx.landed();
    assert!(fx.runs("whole").is_empty(), "{:?}", fx.runs("whole"));
    assert_eq!(
        fx.runs("step"),
        ["--workspace -- --skip tests::slow"],
        "{}",
        fx.notes()
    );
    let greens =
        fx.d.store
            .suite_green_bases("scratch", "cargo-workspace")
            .unwrap();
    assert!(greens.is_empty(), "{greens:?}");

    let fx = start(Setup {
        overrides: &[(KEY_LEVEL, "full"), (KEY_OVERRIDE, "true")],
        ..Default::default()
    });
    fx.landed();
    assert_eq!(fx.runs("whole").len(), 1, "{}", fx.logs());
    assert!(fx.runs("step").is_empty(), "{:?}", fx.runs("step"));
}

#[test]
fn a_red_to_be_proved_again_runs_whatever_its_group() {
    let fx = start(Setup {
        checks: &[json!({"name": "unit"})],
        reds: &["tests::slow"],
        ..Default::default()
    });
    fx.landed();
    for who in ["unit", "step", "whole"] {
        for line in fx.runs(who) {
            assert!(!skips(&line, "tests::slow"), "{who}: {line}\n{}", fx.logs());
        }
    }
    let unit = fx.runs("unit");
    assert!(runs_it(&unit[0], "tests::slow"), "{unit:?}");
}

#[test]
fn a_test_already_green_on_the_tree_is_not_run_again_on_this_mac() {
    let fx = start(Setup {
        green: &["tests::quick"],
        ..Default::default()
    });
    fx.landed();
    let step = fx.runs("step");
    assert_eq!(step.len(), 1, "{step:?}\n{}", fx.logs());
    assert!(skips(&step[0], "tests::quick"), "{step:?}");
    // What has no pass of its own is run.
    assert!(!skips(&step[0], "tests::unmeasured"), "{step:?}");
    let notes = fx.notes();
    assert!(notes.contains("already green on this tree"), "{notes}");
}

#[test]
fn a_filtered_run_that_runs_nothing_does_not_widen_to_the_whole_suite() {
    let fx = start(Setup {
        edit: Some("touch silent && echo '// x' >> crates/pk/src/lib.rs"),
        ..Default::default()
    });
    fx.landed();
    assert!(fx.runs("whole").is_empty(), "{:?}", fx.runs("whole"));
    assert_eq!(fx.runs("step").len(), 1, "{}", fx.logs());
    let notes = fx.notes();
    assert!(
        notes.contains("nothing in this step's groups ran"),
        "{notes}"
    );
    drop(fx.s);
}

#[test]
fn a_name_that_would_also_skip_a_test_that_runs_is_left_in() {
    let fx = start(Setup {
        times: Some(&[
            ("tests::slow", 60_000),
            ("tests::slow_but_quick", 100),
            ("tests::quick", 100),
        ]),
        edit: Some(
            r"printf '#[cfg(test)]\nmod tests {\n    #[test]\n    fn slow_but_quick() {}\n}\n' >> crates/pk/src/lib.rs",
        ),
        ..Default::default()
    });
    fx.landed();
    // `--skip tests::slow` would skip `tests::slow_but_quick` too.
    assert_eq!(fx.runs("step"), ["-p pk --lib"], "{}", fx.logs());
}

#[test]
fn the_nightly_runs_a_suite_green_elsewhere_and_its_times_sort_the_groups_again() {
    let fx = start(Setup::default());
    fx.landed();
    let d = &fx.d;
    let pid = d.project_id_by_name("scratch").unwrap();
    let project = d.project(pid).unwrap().clone();
    let tip = mason_landing::git::run(&project.path, &["rev-parse", "main"]).unwrap();
    // A CI job proved the suite at the tip, and recorded no test time.
    d.store
        .put_suite_green(
            "scratch",
            "cargo-workspace",
            tip.trim(),
            3,
            mason_daemon::daemon::now_ms(),
        )
        .unwrap();
    // The table MASON's own project holds, fired by its schedule with no trigger set.
    let doc: toml_edit::DocumentMut = "[schedule.nightly-times]\nkind = \"suites\"\nat = \"04:00\"\nsuites = [\"cargo-workspace\"]\n"
        .parse()
        .unwrap();
    let spec = mason_daemon::schedule::parse("scratch", &doc).unwrap();
    let said = run_suites(d, &project, &spec[0], mason_daemon::daemon::now_ms());
    let rows = d.store.full_tests("scratch", "nightly-times").unwrap();
    assert_eq!(rows[0].trigger, mason_core::full_test::NIGHTLY, "{said}");
    assert_eq!(fx.runs("whole").len(), 1, "{said}\n{:?}", fx.runs("whole"));
    let quick = d
        .store
        .test_group_rows("scratch", Some("cargo-workspace"))
        .unwrap()
        .into_iter()
        .find(|r| r.test == "tests::quick")
        .unwrap();
    // The mean of 0.1 s and 30 s is past the fast group.
    assert_eq!(quick.group, "medium", "{quick:?}");
}

#[test]
fn a_list_too_long_for_a_command_line_leaves_out_the_slowest_that_fit() {
    // 1,500 slow tests with long names: their `--skip` words pass the limit of a command line.
    // The higher the number, the longer the recorded time.
    let names: Vec<String> = (0..1500)
        .map(|i| format!("slow_{}_{i:04}", "x".repeat(80)))
        .collect();
    let lib = format!(
        "#[cfg(test)]\nmod tests {{\n    #[test]\n    fn quick() {{}}\n{}}}\n",
        names
            .iter()
            .map(|n| format!("    #[test]\n    fn {n}() {{}}\n"))
            .collect::<String>()
    );
    let full: Vec<String> = names.iter().map(|n| format!("tests::{n}")).collect();
    let mut times: Vec<(&str, u64)> = full.iter().map(String::as_str).zip(60_000..).collect();
    times.push(("tests::quick", 100));
    let fx = start(Setup {
        lib: Some(&lib),
        times: Some(&times),
        ..Default::default()
    });
    fx.landed();
    let step = fx.runs("step");
    assert_eq!(step.len(), 1, "{}", fx.logs());
    let line = &step[0];
    assert!(line.len() <= 96 * 1024, "{}", line.len());
    assert!(runs_it(line, "tests::quick"));
    let left: Vec<bool> = full.iter().map(|n| skips(line, n)).collect();
    let kept = left.iter().filter(|l| **l).count();
    assert!(kept > 0 && kept < full.len(), "{kept}");
    // Exactly the slowest are left out.
    assert!(left[full.len() - kept..].iter().all(|l| *l), "{kept}");
    let notes = fx.notes();
    let said = format!("test groups: {kept} of 1501 picked tests left out");
    assert!(notes.contains(&said), "{notes}");
    let unfit = format!("{} more did not fit the command", full.len() - kept);
    assert!(notes.contains(&unfit), "{notes}");
}

#[test]
fn a_landing_list_too_long_leaves_out_the_slowest_that_fit() {
    use crate::test_groups_landing as landing;
    let names: Vec<String> = (0..1500)
        .map(|i| format!("slow_{}_{i:04}", "x".repeat(80)))
        .collect();
    let a: String = std::iter::once("quick")
        .chain(names.iter().map(String::as_str))
        .map(|n| format!("#[test]\nfn {n}() {{}}\n"))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = landing::world(&log, landing::LANDING, true, &a);
    let mut times: Vec<(String, u64)> = names.iter().cloned().zip(60_000..).collect();
    times.push(("quick".to_string(), 10));
    let now = mason_daemon::daemon::now_ms();
    w.d.store
        .record_test_times("scratch", "cargo", "local", &times, now)
        .unwrap();
    let edited = landing::edit(&a);
    landing::land(&w, w.task("one", &[("crates/a/src/lib.rs", &edited)]));
    let ran = landing::ran(&log);
    assert_eq!(ran.len(), 1, "{}", landing::notes(&w));
    let line = &ran[0];
    assert!(line.len() <= 96 * 1024, "{}", line.len());
    assert!(!skips(line, "quick"));
    let left: Vec<bool> = names.iter().map(|n| skips(line, n)).collect();
    let kept = left.iter().filter(|l| **l).count();
    assert!(kept > 0 && kept < names.len(), "{kept}");
    // Exactly the slowest are left out.
    assert!(left[names.len() - kept..].iter().all(|l| *l), "{kept}");
    let notes = landing::notes(&w);
    let said = format!("test groups: {kept} of 1501 picked tests left out");
    assert!(notes.contains(&said), "{notes}");
    let unfit = format!("{} more did not fit the command", names.len() - kept);
    assert!(notes.contains(&unfit), "{notes}");
}

#[test]
fn a_test_the_agent_names_runs_whatever_its_group() {
    let fx = start(Setup {
        checks: &[json!({"name": "unit", "tests": ["tests::slow"]})],
        ..Default::default()
    });
    fx.landed();
    let named = fx.runs("named");
    assert_eq!(named.len(), 1, "{named:?}\n{}", fx.logs());
    assert!(named[0].contains("tests::slow"), "{named:?}");
    assert!(!named[0].contains("--skip"), "{named:?}");
}

#[test]
fn a_fast_test_that_passed_in_development_is_not_run_again_by_the_test_step() {
    let fx = start(Setup {
        checks: &[json!({"name": "unit"})],
        commit_after: Some("true"),
        ..Default::default()
    });
    fx.landed();
    assert!(
        !fx.step_runs_quick(),
        "{:?}\n{}",
        fx.runs("step"),
        fx.logs()
    );
    let notes = fx.notes();
    assert!(notes.contains("already green on this tree"), "{notes}");
    assert_eq!(fx.develop_passes(), ["tests::quick"]);
    // Nothing else reads them: not the card of a red full run, not landing or debts.
    let names = ["tests::quick".to_string()];
    let passed_on =
        fx.d.store
            .green_trees("scratch", &fx.family(), DEVELOP_KIND, 10)
            .unwrap();
    assert!(!passed_on.is_empty());
    assert!(fx
        .d
        .store
        .green_rows_of("scratch", &names, &passed_on)
        .unwrap()
        .is_empty());
    let trees =
        fx.d.store
            .green_trees("scratch", &fx.family(), GREEN_KIND, 10)
            .unwrap();
    assert!(trees.is_empty(), "{trees:?}");
    println!("after landing: whole {:?}", fx.runs("whole"));
}

#[test]
fn an_edit_after_the_check_makes_the_test_run_again() {
    let fx = start(Setup {
        checks: &[json!({"name": "unit"})],
        commit_after: Some("echo '// y' >> crates/pk/src/lib.rs"),
        ..Default::default()
    });
    fx.landed();
    assert!(fx.step_runs_quick(), "{:?}", fx.runs("step"));
}

#[test]
fn a_check_during_which_a_file_changed_records_nothing() {
    let fx = start(Setup {
        mark: Some("mutate"),
        checks: &[json!({"name": "unit"})],
        commit_after: Some("true"),
        ..Default::default()
    });
    fx.landed();
    assert!(fx.develop_passes().is_empty(), "{:?}", fx.develop_passes());
    assert!(fx.step_runs_quick(), "{:?}", fx.runs("step"));
}

#[test]
fn a_test_that_later_failed_on_the_same_tree_is_not_credited() {
    let fx = start(Setup {
        mark: Some("fail-twice"),
        checks: &[
            json!({"name": "unit"}),
            json!({"name": "unit", "fresh": true}),
        ],
        commit_after: Some("true"),
        ..Default::default()
    });
    fx.landed();
    assert_eq!(fx.runs("unit").len(), 2, "{}", fx.logs());
    assert!(fx.step_runs_quick(), "{:?}", fx.runs("step"));
}

#[test]
fn a_known_red_test_is_not_credited() {
    let fx = start(Setup {
        checks: &[json!({"name": "unit"})],
        commit_after: Some("true"),
        known_red: Some("tests::quick"),
        ..Default::default()
    });
    fx.landed();
    assert!(fx.step_runs_quick(), "{:?}", fx.runs("step"));
}

#[test]
fn a_project_without_groups_keeps_no_passes_of_a_check() {
    let fx = start(Setup {
        no_groups: true,
        checks: &[json!({"name": "unit"})],
        commit_after: Some("true"),
        ..Default::default()
    });
    fx.landed();
    assert!(fx.develop_passes().is_empty(), "{:?}", fx.develop_passes());
    assert!(fx.step_runs_quick(), "{:?}", fx.runs("step"));
}

#[test]
fn a_run_that_left_tests_out_pays_no_level_debt_and_lifts_no_known_red() {
    let fx = start(Setup {
        known_red: Some("tests::slow"),
        level_debt: true,
        ..Default::default()
    });
    fx.landed();
    let debt = fx.d.store.debts(Some(fx.t.0), false).unwrap()[0].clone();
    let pid = fx.d.project_id_by_name("scratch").unwrap();
    let project = fx.d.project(pid).unwrap().clone();
    let tip = mason_landing::git::run(&project.path, &["rev-parse", "main"]).unwrap();
    fx.d.store.set_debt_landed(debt.id, tip.trim()).unwrap();
    mason_daemon::suites::settle_debts(&fx.d);
    let after = fx.d.store.debts(Some(fx.t.0), false).unwrap();
    assert_eq!(after[0].status, "open", "{}", after[0].how);
    let ledger = fx.d.store.ledger().unwrap();
    assert!(ledger.iter().any(|r| r.test == "tests::slow"), "{ledger:?}");
}

#[test]
fn a_gate_run_that_left_tests_out_is_no_green_for_the_test_step() {
    let fx = start(Setup {
        gate: true,
        ..Default::default()
    });
    fx.landed();
    // The gate's run, then the step's own, which runs what the gate left out as unmeasured.
    let step = fx.runs("step");
    assert_eq!(step.len(), 2, "{step:?}\n{}", fx.logs());
    assert!(runs_it(&step[1], "tests::unmeasured"), "{step:?}");
    let notes = fx.notes();
    assert!(!notes.contains("green at the submit gate"), "{notes}");
}

#[test]
fn the_rerun_after_a_red_check_filters_its_pick() {
    // Only an unscoped check runs a red again: its suite is the step's own.
    let fx = start(Setup {
        mark: Some("red-once"),
        commit_after: Some("true"),
        checks: &[
            json!({"name": "tests"}),
            json!({"name": "tests", "fresh": true}),
        ],
        ..Default::default()
    });
    fx.landed();
    let named = fx.runs("named");
    assert_eq!(named.len(), 1, "{named:?}\n{}", fx.logs());
    assert!(named[0].contains("tests::quick"), "{named:?}");
    // The two checks, then the test step.
    let runs = fx.runs("step");
    assert_eq!(runs.len(), 3, "{runs:?}\n{}", fx.logs());
    assert!(!runs_it(&runs[1], "tests::slow"), "{runs:?}");
}

/// What the nightly schedule of these tests is read from.
fn nightly_spec() -> mason_daemon::schedule::Spec {
    let doc: toml_edit::DocumentMut =
        "[schedule.nightly-times]\nkind = \"suites\"\nat = \"04:00\"\nsuites = [\"cargo-workspace\"]\n"
            .parse()
            .unwrap();
    mason_daemon::schedule::parse("scratch", &doc)
        .unwrap()
        .remove(0)
}

/// Hold the one `compile` slot, as another run does.
fn hold_compile(d: &Arc<Daemon>) -> mason_daemon::sched::Lease {
    d.broker.declare("compile", 1);
    d.broker
        .acquire(
            TaskId(900),
            "holder",
            mason_scheduler::Rank::new(false, 1, 2, 1, 900, false),
            mason_scheduler::Needs::of(&[("compile", 1)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap()
}

fn nightly_thread(d: &Arc<Daemon>) -> std::thread::JoinHandle<String> {
    let d = d.clone();
    std::thread::spawn(move || {
        let pid = d.project_id_by_name("scratch").unwrap();
        let project = d.project(pid).unwrap().clone();
        run_suites(
            &d,
            &project,
            &nightly_spec(),
            mason_daemon::daemon::now_ms(),
        )
    })
}

#[test]
fn the_nightly_of_a_project_with_groups_gets_its_slot_before_an_older_task() {
    let fx = start(Setup::default());
    fx.landed();
    let d = &fx.d;
    let held = hold_compile(d);
    // A task is in line first, and has been in the pipeline for longer.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (d2, log) = (d.clone(), fx.dir.path().join("ran"));
    let task = std::thread::spawn(move || {
        let lease = d2
            .broker
            .acquire(
                TaskId(901),
                "a task",
                mason_scheduler::Rank::new(false, 3, 2, 2, 901, false),
                mason_scheduler::Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        // What had run when the task got the slot.
        let ran = std::fs::read_to_string(log).unwrap_or_default();
        let _ = wait.recv();
        drop(lease);
        ran
    });
    wait_for("the task to be in line", 60, || {
        d.broker.compilation().pending.len() == 1
    });
    let nightly = nightly_thread(d);
    wait_for("both to be in line", 60, || {
        d.broker.compilation().pending.len() == 2
    });
    drop(held);
    go.send(()).unwrap();
    let ran = task.join().unwrap();
    let said = nightly.join().unwrap();
    assert!(
        ran.lines().any(|l| l.starts_with("whole")),
        "the nightly had not run when the task got the slot: {said}\n{ran}"
    );
}

#[test]
fn a_nightly_cut_off_by_a_stopping_daemon_stays_open_on_the_record() {
    let fx = start(Setup::default());
    fx.landed();
    let d = &fx.d;
    let _held = hold_compile(d);
    let nightly = nightly_thread(d);
    wait_for("the nightly to be in line", 60, || {
        !d.broker.compilation().pending.is_empty()
    });
    d.shut_down();
    let said = nightly.join().unwrap();
    assert!(said.contains("starts again"), "{said}");
    let rows = d.store.full_tests("scratch", "nightly-times").unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].finished_ms, rows[0].verdict.as_str()), (0, ""));
    assert!(mason_daemon::ci_schedule::lost_nightly(&rows));
}

#[test]
fn a_nightly_an_earlier_daemon_left_open_starts_again_once() {
    // `when_quiet` only: no time of day falls due while the test runs.
    let fx = start(Setup {
        registration: "\n[schedule.nightly-times]\nkind = \"suites\"\nwhen_quiet = \"30m\"\nsuites = [\"cargo-workspace\"]\n",
        ..Default::default()
    });
    fx.landed();
    let d = &fx.d;
    let rows = || d.store.full_tests("scratch", "nightly-times").unwrap();
    mason_daemon::introspect::tick(d);
    assert!(rows().is_empty(), "nothing is due: {:?}", rows());
    d.store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly-times".into(),
            commit: "gone".into(),
            trigger: mason_core::full_test::NIGHTLY.into(),
            started_ms: mason_daemon::daemon::now_ms(),
            ..Default::default()
        })
        .unwrap();
    mason_daemon::introspect::tick(d);
    // A second look while it runs starts no other.
    mason_daemon::introspect::tick(d);
    wait_for("the nightly to run again", 120, || {
        let r = rows();
        r.len() == 2 && r.iter().all(|r| r.finished_ms > 0)
    });
    let r = rows();
    assert_eq!(r[0].trigger, mason_core::full_test::NIGHTLY);
    assert_eq!(r[0].verdict, mason_core::full_test::GREEN, "{r:?}");
    assert_eq!(r[1].verdict, mason_core::full_test::CUT_OFF, "{r:?}");
    assert_eq!(fx.runs("whole").len(), 1, "{:?}", fx.runs("whole"));
    mason_daemon::introspect::tick(d);
    assert_eq!(rows().len(), 2, "it is over, so nothing is due");
}

#[test]
fn a_local_test_step_keeps_its_passes_for_landing() {
    let fx = start(Setup::default());
    fx.landed();
    assert_eq!(fx.local_passes(), ["tests::quick"], "{}", fx.logs());
}

#[test]
fn a_local_step_that_left_a_file_behind_keeps_no_pass() {
    let fx = start(Setup {
        mark: Some("stray"),
        ..Default::default()
    });
    fx.landed();
    assert!(!fx.runs("step").is_empty(), "{}", fx.logs());
    assert!(fx.local_passes().is_empty(), "{:?}", fx.local_passes());
}

/// The run itself puts the file back, so that only the check at its start can see the edit.
#[test]
fn a_local_step_that_began_with_an_uncommitted_edit_keeps_no_pass() {
    let fx = start(Setup {
        mark: Some("tidy"),
        leftover: Some(
            "git update-index --assume-unchanged .mason/smoke-tests.txt && echo '# z' >> .mason/smoke-tests.txt",
        ),
        ..Default::default()
    });
    fx.landed();
    assert!(!fx.runs("step").is_empty(), "{}", fx.logs());
    assert!(fx.local_passes().is_empty(), "{:?}", fx.local_passes());
}

/// The commit holds the same tree, so only `HEAD` shows that it moved.
#[test]
fn a_local_step_during_which_head_moved_keeps_no_pass() {
    let fx = start(Setup {
        mark: Some("move"),
        ..Default::default()
    });
    fx.landed();
    assert!(!fx.runs("step").is_empty(), "{}", fx.logs());
    assert!(fx.local_passes().is_empty(), "{:?}", fx.local_passes());
}
