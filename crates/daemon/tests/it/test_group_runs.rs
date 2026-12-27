// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Test groups (`docs/test-groups.md`): what `run_check` and the test step run of their pick.
//!
//! The suites' commands are a script that writes its arguments down and prints one passing test
//! line, so what a step would have run is read from the arguments.

use crate::support;
use mason_core::testing_level::{KEY_LEVEL, KEY_OVERRIDE};
use mason_core::*;
use mason_daemon::ci_schedule::{suites_as, Go, Repo};
use mason_daemon::http::render_logs;
use mason_daemon::schedule::CiSpec;
use mason_daemon::suites::record_check_evidence;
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
/// tests out prints no test line.
const RUN: &str = r##"log="$1"; who="$2"; shift 2
echo "$who $*" >> "$log"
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
suites = ["full"]
uses = {{ compile = 1 }}
on_red = "develop"
max_rounds = 3
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.full]
command = "sh run.sh {log} whole"
dev_command = "sh run.sh {log} step {{tests_for_change}}"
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
"crates/**" = ["full", "cargo-unit"]
"#
    )
}

const LIB: &str = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn quick() {}\n\n    #[test]\n    fn slow() {}\n\n    #[test]\n    fn unmeasured() {}\n}\n";

struct Fx {
    s: Scratch,
    d: Arc<Daemon>,
    t: TaskId,
    dir: tempfile::TempDir,
}

#[derive(Default)]
struct Setup<'a> {
    /// No `[test_groups]` in the registration file.
    no_groups: bool,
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
    let wait = format!(
        "while [ ! -e {go} ]; do sleep 0.1; done && {edit} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change && git rev-parse 'HEAD^{{tree}}' > {tree}.part && mv {tree}.part {tree} && while [ ! -e {ready} ]; do sleep 0.1; done",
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
    turns.push(
        json!({"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}),
    );
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [Value::Array(turns)]}}),
    );
    if !setup.no_groups {
        s.write_project("scratch", "true", GROUPS);
    }
    let def = definition(dir.path());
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
    let times: Vec<(String, u64)> = setup
        .times
        .unwrap_or(&[("tests::quick", 100), ("tests::slow", 60_000)])
        .iter()
        .map(|(n, ms)| (n.to_string(), *ms))
        .collect();
    let now = mason_daemon::daemon::now_ms();
    for suite in ["full", "cargo-workspace"] {
        d.store
            .record_test_times("scratch", suite, "local", &times, now)
            .unwrap();
    }
    let t = file_task_as(
        &d,
        "Groups",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    for (k, v) in setup.overrides {
        d.store.set_task_override(t.0, k, v, "brian", 0).unwrap();
    }
    if !setup.reds.is_empty() {
        let reds: Vec<String> = setup.reds.iter().map(|r| r.to_string()).collect();
        d.store.put_task_step_red(t.0, "full", &reds).unwrap();
    }
    std::fs::write(&go, "").unwrap();
    for _ in 0..1200 {
        if tree.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !setup.green.is_empty() {
        let def = mason_definition::parse(&def).unwrap_or_else(|p| panic!("{p:?}"));
        let log: String = setup
            .green
            .iter()
            .map(|t| format!("test {t} ... ok\n"))
            .collect();
        assert!(record_check_evidence(
            &d.store,
            "scratch",
            &def,
            def.testing.suite("full").unwrap(),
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
    Fx { s, d, t, dir }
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
    let greens = fx.d.store.suite_green_bases("scratch", "full").unwrap();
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
        overrides: &[(KEY_LEVEL, "full")],
        ..Default::default()
    });
    fx.landed();
    assert!(fx.runs("whole").is_empty(), "{:?}", fx.runs("whole"));
    assert_eq!(
        fx.runs("step"),
        ["--workspace -- --skip tests::slow"],
        "{}",
        fx.logs()
    );
    let greens = fx.d.store.suite_green_bases("scratch", "full").unwrap();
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
    let repo = Real { d: d.clone(), pid };
    let tip = repo.tip().unwrap();
    // A CI job proved the suite at the tip, and recorded no test time.
    d.store
        .put_suite_green("scratch", "full", &tip, 3, mason_daemon::daemon::now_ms())
        .unwrap();
    let ci = CiSpec {
        suites: vec!["full".into()],
        ..Default::default()
    };
    let go = Go {
        schedule: "nightly-times",
        trigger: mason_core::full_test::NIGHTLY,
        force: false,
    };
    let said = suites_as(d, pid, &ci, &repo, mason_daemon::daemon::now_ms(), &go);
    assert_eq!(fx.runs("whole").len(), 1, "{said}\n{:?}", fx.runs("whole"));
    let quick = d
        .store
        .test_group_rows("scratch", Some("full"))
        .unwrap()
        .into_iter()
        .find(|r| r.test == "tests::quick")
        .unwrap();
    // The mean of 0.1 s and 30 s is past the fast group.
    assert_eq!(quick.group, "medium", "{quick:?}");
}

/// The repository as the schedule reads it.
struct Real {
    d: Arc<Daemon>,
    pid: ProjectId,
}

impl Repo for Real {
    fn fetch(&self) -> Result<(), String> {
        self.d.fetch_remote(self.pid)
    }
    fn tip(&self) -> Result<String, String> {
        let p = self.d.project(self.pid).ok_or("no project")?.clone();
        mason_landing::git::run(&p.path, &["rev-parse", &p.base_ref()])
            .map(|s| s.trim().to_string())
            .map_err(|e| e.to_string())
    }
    fn file_at_tip(&self, _path: &str) -> Result<String, String> {
        Err("no such file".into())
    }
    fn changed_since(&self, _sha: &str) -> Option<Vec<String>> {
        None
    }
}

#[test]
fn the_nightly_timing_schedule_parses() {
    let doc: toml_edit::DocumentMut = "[schedule.nightly-times]\nkind = \"suites\"\nat = \"04:00\"\nsuites = [\"cargo-workspace\"]\n"
        .parse()
        .unwrap();
    let specs = mason_daemon::schedule::parse("mason", &doc).unwrap();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].ci.as_ref().unwrap().suites, ["cargo-workspace"]);
}

#[test]
fn a_list_too_long_for_a_command_line_leaves_nothing_out_and_says_so() {
    // 1,500 slow tests with long names: their `--skip` words pass the limit of a command line.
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
    let mut times: Vec<(&str, u64)> = full.iter().map(|n| (n.as_str(), 60_000)).collect();
    times.push(("tests::quick", 100));
    let fx = start(Setup {
        lib: Some(&lib),
        times: Some(&times),
        ..Default::default()
    });
    fx.landed();
    assert_eq!(fx.runs("step"), ["-p pk --lib"], "{}", fx.logs());
    let notes = fx.notes();
    assert!(notes.contains("too long to pass"), "{notes}");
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
