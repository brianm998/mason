// SPDX-License-Identifier: GPL-3.0-or-later

//! s178: a suite may build first. The build holds `compile` and gives it back before the
//! suite's own `uses` are taken for the run; suites with one build command share one build;
//! `run_check` on a suites step runs only the suites the impact map selects.

use crate::support;
use mason_core::*;
use mason_daemon::http::render_logs;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use support::lw::*;
use support::*;

/// A TAP suite of four tests that pass once `hello.txt` exists.
const CHECKS: &str = r#"#!/bin/sh
echo "1..4"
echo "ok 1 - alpha"
if [ -f hello.txt ]; then echo "ok 2 - hello"; else echo "not ok 2 - hello"; exit 1; fi
echo "ok 3 - gamma"
echo "ok 4 - delta"
"#;

const HEAD: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.land]
type = "landing"
category = "landing"
"#;

fn commit(cmd: &str, msg: &str, check: bool) -> Value {
    let mut turns = vec![
        json!({"sh": format!("{cmd} && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{msg}'")}),
    ];
    if check {
        turns.push(json!({"call": {"tool": "run_check", "args": {"name": "tests"}}}));
    }
    turns.push(
        json!({"call": {"tool": "submit_change", "args": {"summary": msg, "head": "$HEAD"}}}),
    );
    Value::Array(turns)
}

fn start(turns: Vec<Value>, definition: &str) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("false", json!({"steps": {"develop": turns}}));
    s.push_files(
        &[(".mason/mason.toml", definition), ("checks.sh", CHECKS)],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    (s, d)
}

fn exists(p: &Path) -> bool {
    p.exists()
}

/// What the broker holds of `compile` and `test-suite`, once it reads `want` or the wait is
/// over. A reading can be briefly high: a child that another test forked keeps a copy of a
/// dropped slot lock until it execs, and a broker pass in that window counts the slot as held
/// outside the queue. Each try takes a snapshot, whose pass lets such a holder go.
fn holdings(d: &Arc<mason_daemon::Daemon>, want: (u32, u32)) -> (u32, u32) {
    let mut got = (0, 0);
    let _ = try_wait_for_exact("the holdings", 30, 20, || {
        d.broker.snapshot();
        got = (d.broker.used("compile"), d.broker.used("test-suite"));
        got == want
    });
    got
}

#[test]
fn a_build_holds_compile_and_the_run_holds_only_the_suites_own_uses() {
    let gates = tempfile::tempdir().unwrap();
    let g = gates.path().display().to_string();
    let definition = format!(
        r#"{HEAD}
[step.test]
type = "test"
category = "testing"
uses = {{ compile = 1, test-suite = 1 }}
suites = ["checks", "again"]
on_red = "develop"
max_rounds = 2
next = "land"

[suite.checks]
build = "echo b >> {g}/builds; touch {g}/building; while [ ! -f {g}/go-build ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done"
command = "touch {g}/running; while [ ! -f {g}/go-run ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done; sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
uses = {{ test-suite = 1 }}

[suite.again]
build = "echo b >> {g}/builds; touch {g}/building; while [ ! -f {g}/go-build ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done"
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
uses = {{ test-suite = 1 }}
"#,
        owner = std::process::id()
    );
    let (_s, d) = start(
        vec![commit(
            "echo hello > hello.txt && echo x > u-$(basename \"$PWD\").txt",
            "add hello",
            false,
        )],
        &definition,
    );
    let t = file_task_as(
        &d,
        "Builds",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    let (building, running) = (gates.path().join("building"), gates.path().join("running"));
    // The task's state, its logs and the broker, for a wait or a holding that fails.
    let report = || describe_task(&d, t);
    wait_for_reporting("the build to start", 90, || exists(&building), report);
    // Holdings, read from the broker: the build holds compile and nothing else.
    let (compile, suite) = holdings(&d, (1, 0));
    assert_eq!(compile, 1, "the build holds compile\n{}", report());
    assert_eq!(suite, 0, "and not the run's slot\n{}", report());
    std::fs::write(gates.path().join("go-build"), "").unwrap();
    wait_for_reporting("the run to start", 90, || exists(&running), report);
    let (compile, suite) = holdings(&d, (0, 1));
    assert_eq!(
        compile,
        0,
        "compile was given back before the run\n{}",
        report()
    );
    assert_eq!(suite, 1, "the run holds the suite's own uses\n{}", report());
    std::fs::write(gates.path().join("go-run"), "").unwrap();
    let over = || {
        matches!(
            state_of(&d, t),
            State::Landed | State::Failed | State::Canceled
        )
    };
    wait_for_reporting("the task to land", 90, over, report);
    assert_eq!(state_of(&d, t), State::Landed, "{}", report());
    // The second suite has the same build command, so the tree was built once.
    let builds = std::fs::read_to_string(gates.path().join("builds")).unwrap();
    assert_eq!(builds.lines().count(), 1, "one build per tree: {builds}");
    let (compile, suite) = holdings(&d, (0, 0));
    assert_eq!(compile, 0, "{}", report());
    assert_eq!(suite, 0, "{}", report());
}

fn two_suites(extra_binding: &str) -> String {
    format!(
        r#"{HEAD}
[step.test]
type = "test"
category = "testing"
uses = {{ compile = 1, test-suite = 1 }}
suites = ["first", "second"]
on_red = "develop"
max_rounds = 2
next = "land"

[suite.first]
build = "true"
command = "echo RAN-FIRST; sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"

[suite.second]
build = "true"
command = "echo RAN-SECOND; sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"

{extra_binding}

[impact]
"first/**" = ["first"]
"second/**" = ["second"]
"hello.txt" = ["second"]
"#
    )
}

#[test]
fn run_check_runs_only_the_development_suites_the_impact_map_selects() {
    let definition = two_suites("[binding.unit]\nwhen = [\"development\", \"test_step\"]");
    let (_s, d) = start(
        vec![commit(
            "mkdir -p second && echo hello > hello.txt && echo x > second/f-$(basename \"$PWD\").txt",
            "change the second",
            true,
        )],
        &definition,
    );
    let t = file_task_as(
        &d,
        "Selected",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    let logs = render_logs(&d, t.0);
    assert!(logs.contains("RAN-SECOND"), "{logs}");
    assert!(!logs.contains("RAN-FIRST"), "{logs}");
    assert!(logs.contains("second: passed"), "{logs}");
    assert!(logs.contains("first: not run"), "{logs}");
}

#[test]
fn run_check_without_a_development_binding_keeps_the_single_command() {
    // No binding: the suites run in the test step only, and run_check runs the project's
    // `test` command as before.
    let (_s, d) = {
        let s = Scratch::new(
            "echo FROM-THE-PROJECT-TEST",
            json!({"steps": {"develop": [commit(
                "echo hello > hello.txt",
                "change",
                true,
            )]}}),
        );
        s.push_files(
            &[
                (".mason/mason.toml", &two_suites("")),
                ("checks.sh", CHECKS),
            ],
            "project setup",
        );
        let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
        (s, d)
    };
    let t = file_task_as(
        &d,
        "Single",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    let logs = render_logs(&d, t.0);
    assert!(logs.contains("FROM-THE-PROJECT-TEST"), "{logs}");
    assert!(!logs.contains("second: passed"), "{logs}");
}

/// One suite that can be narrowed: a rerun template for test filters and a development command
/// for packages. Its `command`, which the test step runs, says RAN-FULL.
fn narrowable() -> String {
    format!(
        r#"{HEAD}
[step.test]
type = "test"
category = "testing"
uses = {{ compile = 1, test-suite = 1 }}
suites = ["only"]
on_red = "develop"
max_rounds = 2
next = "land"

[suite.only]
command = "echo RAN-FULL; sh checks.sh"
rerun = "echo RAN-RERUN {{tests}}; sh checks.sh"
dev_command = "echo RAN-DEV {{packages}}; sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"

[binding.unit]
when = ["development", "test_step"]

[impact]
"hello.txt" = ["only"]
"#
    )
}

#[test]
fn a_scoped_run_check_runs_the_narrowed_command_and_the_test_step_still_runs_it_all() {
    let turns = json!([
        {"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "run_check", "args": {"name": "tests", "tests": ["foo"]}}},
        {"call": {"tool": "run_check", "args": {"name": "tests", "packages": ["pk-one"]}}},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let (_s, d) = start(vec![turns], &narrowable());
    let t = file_task_as(
        &d,
        "Scoped",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    let logs = render_logs(&d, t.0);
    assert!(logs.contains("RAN-RERUN foo"), "{logs}");
    assert!(logs.contains("RAN-DEV -p pk-one"), "{logs}");
    assert!(
        logs.contains("this green covers only those tests"),
        "{logs}"
    );
    // Neither scoped green stood in for the test step: it ran the whole suite.
    assert!(logs.contains("RAN-FULL"), "{logs}");
}

/// s523: after a red full run, an unscoped `run_check` re-runs only the failing tests and the
/// changed packages; after a green run it runs what the change affects;
/// `full: true` is always full.
#[test]
fn after_a_red_full_run_an_unscoped_check_reruns_only_the_failures_and_the_changed_crates() {
    // The failing test is named by the full command and by the re-run, until `hello.txt` exists.
    let def = narrowable()
        .replace(
            r#"command = "echo RAN-FULL; sh checks.sh""#,
            r#"command = "echo RAN-FULL; echo 'test a::b ... FAILED'; sh checks.sh""#,
        )
        .replace(
            "rerun = \"echo RAN-RERUN {tests};",
            "rerun = \"echo RAN-RERUN {tests}; [ -f crates/pk/hello.txt ] || echo 'test a::b ... FAILED';",
        )
        .replace(r#""hello.txt" = ["only"]"#, r#""crates/**" = ["only"]"#);
    // Every changed path belongs to the one crate, so the changed packages can be named.
    let checks = CHECKS.replace("hello.txt", "crates/pk/hello.txt");
    let run = json!({"call": {"tool": "run_check", "args": {"name": "tests"}}});
    let turns = json!([
        {"sh": "mkdir -p crates/pk/src && printf '[package]\\nname = \"pk\"\\nversion = \"0.1.0\"\\nedition = \"2021\"\\n' > crates/pk/Cargo.toml && : > crates/pk/src/lib.rs && git add -A && git -c user.name=t -c user.email=t@t commit -qm crate"},
        // Full, red: no hello.txt yet.
        {"call": {"tool": "run_check", "args": {"name": "tests", "full": true}}},
        // Narrowed to the one failure and the changed crate; still red.
        run,
        {"sh": "echo hello > crates/pk/hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm fix"},
        // Narrowed again (the last run was red); green.
        run,
        // Green last time: what the change affects.
        run,
        {"call": {"tool": "run_check", "args": {"name": "tests", "full": true, "why": "touched build.rs"}}},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": vec![turns]}}));
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("checks.sh", checks.as_str()),
            (".gitignore", "Cargo.lock\n"),
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/pk\"]\nresolver = \"2\"\n",
            ),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(
        &d,
        "Rerun",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    let logs = render_logs(&d, t.0);
    assert_eq!(
        logs.matches("this re-ran the 1 tests that failed and the crates you changed")
            .count(),
        2,
        "{logs}"
    );
    assert!(logs.contains("RAN-RERUN a::b"), "{logs}");
    assert!(logs.contains("RAN-DEV -p pk"), "{logs}");
    assert!(
        !logs.contains("the full run comes before you submit"),
        "{logs}"
    );
    assert!(logs.contains("Full run (why: touched build.rs)"), "{logs}");
}

/// An unscoped `run_check` runs what the change affects, not the whole suite (2026-11-18: 87 of
/// 111 develop checks ran every test binary), and the test step still runs it all.
#[test]
fn an_unscoped_run_check_runs_what_the_change_affects_and_the_test_step_runs_it_all() {
    // The change is inside one crate, so the packages it touches can be named.
    let def = narrowable().replace(r#""hello.txt" = ["only"]"#, r#""crates/**" = ["only"]"#);
    let checks = CHECKS.replace("hello.txt", "crates/pk/hello.txt");
    let turns = json!([
        {"sh": "mkdir -p crates/pk/src && printf '[package]\\nname = \"pk\"\\nversion = \"0.1.0\"\\nedition = \"2021\"\\n' > crates/pk/Cargo.toml && : > crates/pk/src/lib.rs && echo hello > crates/pk/hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "run_check", "args": {"name": "tests"}}},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let s = Scratch::new("false", json!({"steps": {"develop": vec![turns]}}));
    s.push_files(
        &[
            (".mason/mason.toml", def.as_str()),
            ("checks.sh", checks.as_str()),
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/pk\"]\nresolver = \"2\"\n",
            ),
        ],
        "project setup",
    );
    let d = s.start();
    let t = file_task_as(
        &d,
        "Default",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    let logs = render_logs(&d, t.0);
    assert!(logs.contains("RAN-DEV -p pk"), "{logs}");
    assert!(logs.contains("Ran what your change affects"), "{logs}");
    assert!(
        !logs.contains("The test step runs the whole workspace"),
        "{logs}"
    );
    assert!(!logs.contains("pass full: true only if"), "{logs}");
    // The test step ran the whole suite.
    assert!(logs.contains("RAN-FULL"), "{logs}");
}

/// A change only to paths no test of a `{tests_for_change}` suite reads (docs, markdown, exit
/// scripts) runs none of it in `run_check`; the test step still runs it whole.
#[test]
fn a_docs_only_change_runs_no_cargo_style_suite_in_run_check() {
    let def = narrowable()
        .replace(
            r#"command = "echo RAN-FULL; sh checks.sh""#,
            r#"command = "echo RAN-FULL; printf '1..3\\nok 1\\nok 2\\nok 3\\n'""#,
        )
        .replace(
            r#"dev_command = "echo RAN-DEV {packages}; sh checks.sh""#,
            r#"dev_command = "echo RAN-DEV {tests_for_change}; printf '1..3\\nok 1\\nok 2\\nok 3\\n'""#,
        )
        .replace(r#""hello.txt" = ["only"]"#, r#""docs/**" = ["only"]"#);
    let turns = json!([
        {"sh": "mkdir -p docs && echo note > docs/note.md && git add -A && git -c user.name=t -c user.email=t@t commit -qm docs"},
        {"call": {"tool": "run_check", "args": {"name": "tests"}}},
        {"call": {"tool": "submit_change", "args": {"summary": "docs", "head": "$HEAD"}}}
    ]);
    let (_s, d) = start(vec![turns], &def);
    let t = file_task_as(&d, "Docs", "Please do it.", true, TrustSource::Owner, false);
    wait_state(&d, t, State::Landed, 120);
    let logs = render_logs(&d, t.0);
    assert!(
        logs.contains("only: not run, none of its tests reads what you changed"),
        "{logs}"
    );
    assert!(!logs.contains("RAN-DEV"), "{logs}");
    assert!(logs.contains("RAN-FULL"), "{logs}");
}

/// Only a check filtered to named tests takes the small lane. Narrowed by change or package it
/// can still be a whole integration binary, so it keeps the test step's own lane (2026-11-18).
#[test]
fn only_a_name_filtered_check_takes_the_small_lane() {
    let def = narrowable()
        .replace(
            r#"rerun = "echo RAN-RERUN {tests}; sh checks.sh""#,
            r#"rerun = "echo RAN-RERUN {tests} HELD=$MASON_HELD; sh checks.sh""#,
        )
        .replace(
            r#"dev_command = "echo RAN-DEV {packages}; sh checks.sh""#,
            r#"dev_command = "echo RAN-DEV {packages} HELD=$MASON_HELD; sh checks.sh""#,
        )
        .replace(
            "[step.test]",
            "[resource.test-small]\ncount = 1\n\n[step.test]",
        );
    let turns = json!([
        {"sh": "echo hello > hello.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm change"},
        {"call": {"tool": "run_check", "args": {"name": "tests", "tests": ["foo"]}}},
        {"call": {"tool": "run_check", "args": {"name": "tests", "packages": ["pk-one"]}}},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let (_s, d) = start(vec![turns], &def);
    let t = file_task_as(
        &d,
        "Lanes",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    let logs = render_logs(&d, t.0);
    let line = |tag: &str| {
        logs.lines()
            .find(|l| l.contains(tag))
            .unwrap_or_else(|| panic!("no {tag} line in {logs}"))
            .to_string()
    };
    let rerun = line("RAN-RERUN foo");
    let dev = line("RAN-DEV -p pk-one");
    assert!(
        rerun.contains("test-small") && !rerun.contains("test-suite"),
        "{rerun}"
    );
    assert!(
        dev.contains("test-suite") && !dev.contains("test-small"),
        "{dev}"
    );
}

/// #812: a fast-tracked task (`tests:all` debt) still has its change built and the tests it adds
/// run, by name; the rest of the suite does not run.
fn fast_track_definition(build: &str, rerun: &str) -> String {
    format!(
        r#"{HEAD}
[step.test]
type = "test"
category = "testing"
uses = {{ compile = 1, test-suite = 1 }}
suites = ["only"]
on_red = "develop"
max_rounds = 2
next = "land"

[suite.only]
build = "{build}"
command = "echo RAN-FULL"
rerun = "{rerun}"
parser = "tap"
min_tests = 1
level = "unit"

[binding.unit]
when = ["development", "test_step"]

[impact]
"src/**" = ["only"]
"#
    )
}

/// Run one fast-tracked task whose agent commits `src/a.rs` with `body`, asks for a check and
/// submits. Returns the task's logs once the check's answer is in them.
fn fast_track_check(build: &str, rerun: &str, body: &str) -> String {
    let gate = tempfile::tempdir().unwrap();
    let go = gate.path().join("go");
    let turns = json!([
        {"sh": format!("until [ -f {} ]; do sleep 0.2; done", go.display())},
        {"sh": format!("mkdir -p src && printf '{body}' > src/a.rs && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
        {"call": {"tool": "run_check", "args": {"name": "tests"}}},
        {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
    ]);
    let (_s, d) = start(vec![turns], &fast_track_definition(build, rerun));
    let t = file_task_as(&d, "Fast", "Do it.", true, TrustSource::Owner, false);
    d.store
        .add_debt(
            t.0,
            "scratch",
            mason_daemon::suites::ALL_TESTS,
            "owner skipped",
            "brian",
            false,
            0,
        )
        .unwrap();
    std::fs::write(&go, "go").unwrap();
    // Wait for the check's answer, then until the journals stop growing (the step host writes
    // them asynchronously, so the last lines can trail the answer).
    let mut logs = String::new();
    let mut answered = false;
    let mut stable = 0;
    for _ in 0..1500 {
        let now = render_logs(&d, t.0);
        if now.contains("Not run: the owner skipped testing") {
            answered = true;
            if now == logs {
                stable += 1;
                if stable >= 5 {
                    return now;
                }
            } else {
                stable = 0;
            }
        }
        logs = now;
        std::thread::sleep(Duration::from_millis(200));
    }
    panic!("fast-track check did not finish (answered: {answered}): {logs}");
}

#[test]
fn a_fast_tracked_check_is_red_naming_the_failing_test_the_change_adds() {
    let logs = fast_track_check(
        "true",
        "for n in {tests}; do echo \\\"test m::$n ... FAILED\\\"; done; exit 1",
        "#[test]\\nfn adds_one() {}\\n",
    );
    assert!(logs.contains("RED"), "{logs}");
    assert!(logs.contains("adds_one"), "{logs}");
    assert!(!logs.contains("RAN-FULL"), "{logs}");
}

#[test]
fn a_fast_tracked_check_is_red_when_the_change_does_not_build() {
    let logs = fast_track_check(
        "echo BUILD-BROKEN; exit 1",
        "echo RAN {tests}",
        "fn x() {}\\n",
    );
    assert!(logs.contains("RED"), "{logs}");
    assert!(logs.contains("BUILD-BROKEN"), "{logs}");
}

#[test]
fn a_fast_tracked_green_check_says_it_built_and_ran_only_the_new_test() {
    let logs = fast_track_check(
        "echo BUILD-RAN",
        "echo RAN-ONLY {tests}",
        "#[test]\\nfn adds_one() {}\\n",
    );
    assert!(logs.contains("build of only"), "{logs}");
    assert!(logs.contains("test adds_one"), "{logs}");
    // `sh -c` strips the quotes `shell_word` adds, so the journal has none.
    assert!(logs.contains("RAN-ONLY adds_one"), "{logs}");
    assert!(!logs.contains("RAN-FULL"), "{logs}");
    assert!(!logs.contains("RED"), "{logs}");
}

/// A stand-in for the exit-scripts runner: it records what it was told, and in an agent's check
/// reports one script as too slow for it.
const FAKE_EXITS: &str = r#"#!/bin/sh
echo "step=${MASON_STEP:-check} ran=${MASON_TESTS_ALREADY_RAN:-unset} in_check=${MASON_EXIT_IN_CHECK:-unset}" >> "$1"
if [ "${MASON_EXIT_IN_CHECK:-}" = 1 ]; then echo "NOT RUN s7 (over 900 s, too slow for a check)"; fi
echo "PASS s1"
"#;

/// A stand-in for the repo's scripts/cargo-only.sh, which the daemon runs after the cargo suite's
/// command when an exit-scripts suite runs beside it (#1281): it reports one script as passed.
const CARGO_ONLY_STAND_IN: &str = r#"#!/bin/sh
# Stands in for scripts/cargo-only.sh in the scratch repository.
if [ "$1" = run ] && [ -n "${MASON_CARGO_ONLY_EXTRAS:-}" ]; then
  echo "test cargo-only/s1 ... ok"
fi
exit 0
"#;

/// A check and then a test step over a change the impact map gives `selected` for; returns what
/// the fake runner recorded, and the task's logs.
fn exit_script_runs(selected: &str) -> (String, String) {
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("mark").display().to_string();
    let definition = format!(
        r#"{HEAD}
[step.test]
type = "test"
category = "testing"
uses = {{ test-suite = 1 }}
suites = ["cargo-workspace", "exit-scripts"]
on_red = "develop"
max_rounds = 2
next = "land"

[suite.cargo-workspace]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"

[suite.exit-scripts]
command = "sh run-changed-exit-scripts.sh {mark}"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"

[binding.unit]
when = ["development", "test_step"]

[impact]
"hello.txt" = {selected}
"scripts/exit/**" = {selected}
"#
    );
    // The change adds an exit script: a check runs only a change's own (decision 1709).
    let turns = commit(
        "mkdir -p scripts/exit && echo 'exit 0' > scripts/exit/s40.sh && echo hello > hello.txt",
        "change",
        true,
    );
    let s = Scratch::new("false", json!({"steps": {"develop": [turns]}}));
    s.push_files(
        &[
            (".mason/mason.toml", definition.as_str()),
            ("checks.sh", CHECKS),
            ("run-changed-exit-scripts.sh", FAKE_EXITS),
            // Beside the exit scripts the cargo suite's run ends with this (#1281).
            ("scripts/cargo-only.sh", CARGO_ONLY_STAND_IN),
        ],
        "project setup",
    );
    // A short environmental retry, as the other scratch runs use: the default 30 s could push
    // the wait below out (s2118).
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    let t = file_task_as(
        &d,
        "Exits",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    let waited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wait_state(&d, t, State::Landed, 120)
    }));
    let ran = std::fs::read_to_string(marks.path().join("mark"));
    if waited.is_err() {
        panic!(
            "task did not land; mark file: {ran:?}\n{}",
            describe_task(&d, t)
        );
    }
    let ran = ran.unwrap();
    (ran, describe_task(&d, t))
}

/// #1291: beside the cargo suite, the exit scripts are told its tests already ran, in a check and
/// in the test step; only the check reports a script too slow for it as not run.
#[test]
fn exit_scripts_beside_the_cargo_suite_are_told_its_tests_ran() {
    let (ran, logs) = exit_script_runs(r#"["cargo-workspace", "exit-scripts"]"#);
    assert!(
        ran.lines().any(|l| l == "step=check ran=1 in_check=1"),
        "{ran}"
    );
    assert!(
        ran.lines().any(|l| l == "step=test ran=1 in_check=unset"),
        "{ran}"
    );
    assert!(logs.contains("exit-scripts: passed"), "{logs}");
    assert!(
        logs.contains("exit-scripts: NOT RUN, too slow for a check: s7."),
        "{logs}"
    );
}

#[test]
fn exit_scripts_without_the_cargo_suite_run_their_own_cargo_parts() {
    let (ran, _) = exit_script_runs(r#"["exit-scripts"]"#);
    assert!(
        ran.lines().any(|l| l == "step=check ran=unset in_check=1"),
        "{ran}"
    );
    assert!(
        ran.lines()
            .any(|l| l == "step=test ran=unset in_check=unset"),
        "{ran}"
    );
}

/// A landing world with a batch tier of one suite, `alpha`, whose `build` notes where it ran in
/// `log` and leaves a marker in the checkout, and whose `command` is red without the marker
/// (#4153). The build is red when a file `red.build.alpha` is in the tree.
fn batch_built(window: &str, log: &Path) -> W {
    let landing = format!("{window}[[tier]]\nname = \"batch\"\nsuites = [\"alpha\"]\n");
    let log = log.display().to_string();
    world_built_tweaked(
        &landing,
        "",
        &[(".gitignore", "built.marker\n")],
        false,
        &|def| {
            let plain = "build = \"sh build.sh alpha\"\ncommand = \"sh checks.sh alpha\"\n";
            assert!(def.contains(plain));
            def.replacen(
                plain,
                &format!(
                    "build = \'\'\'pwd >> \"{log}\"; sh build.sh alpha && touch built.marker\'\'\'\n\
                     command = \'\'\'[ -f built.marker ] || {{ echo 1..1; echo \"not ok 1 - alpha\"; exit 1; }}; sh checks.sh alpha\'\'\'\n"
                ),
                1,
            )
        },
    )
}

/// The directories the suite's build ran in, oldest first.
fn builds_in(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Everything landing said of its batches.
fn batch_notes(w: &W) -> String {
    format!("{:?}", w.d.store.batches(Some("scratch"), 10).unwrap())
}

fn tasks_filed(w: &W) -> usize {
    w.d.world().unwrap().tasks.len()
}

#[test]
fn a_landing_batch_builds_a_suite_before_running_it_here() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("builds");
    // The batch forms when the second task is admitted, so no test step has proven its tree.
    let w = batch_built("window = \"20m\"\nmax_size = 2\n", &log);
    let one = w.task("one", &[("a/one.txt", "1")]);
    let two = w.task("two", &[("a/two.txt", "2")]);
    wait_for("both to land", 120, || w.landed(one) && w.landed(two));
    let builds = builds_in(&log);
    assert_eq!(builds.len(), 1, "{builds:?}\n{}", batch_notes(&w));
    assert!(
        !builds[0].contains("base-alpha"),
        "built in the batch worktree: {builds:?}"
    );
    let notes = batch_notes(&w);
    assert!(!notes.contains("merge base"), "nothing is excused: {notes}");
    assert_eq!(tasks_filed(&w), 2, "no fix task: {notes}");
}

#[test]
fn the_base_run_builds_the_suite_first() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("builds");
    let w = batch_built("window = \"2s\"\nmax_size = 1\n", &log);
    let t = w.task("breaks alpha", &[("a/red.alpha", "x")]);
    wait_for("it to go back", 120, || w.sent_back(t).is_some());
    let builds = builds_in(&log);
    assert!(
        builds.iter().any(|b| b.contains("base-alpha")),
        "the base checkout was built: {builds:?}\n{}",
        batch_notes(&w)
    );
    assert!(!w.on_main("a/red.alpha"), "{}", batch_notes(&w));
    assert_eq!(tasks_filed(&w), 1, "no fix task: {}", batch_notes(&w));
}

#[test]
fn a_suite_build_that_fails_in_the_batch_is_red_with_its_output() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("builds");
    let w = batch_built("window = \"2s\"\nmax_size = 1\n", &log);
    let t = w.task("does not build", &[("a/red.build.alpha", "x")]);
    wait_for("it to go back or land", 120, || {
        w.sent_back(t).is_some() || w.landed(t)
    });
    assert!(w.sent_back(t).is_some(), "{}", batch_notes(&w));
    let feedback =
        std::fs::read_to_string(w.d.task_dir(t).join("feedback-history.txt")).unwrap_or_default();
    let said = format!("{feedback}\n{}", batch_notes(&w));
    assert!(said.contains("error[E0061]"), "{said}");
    assert!(!w.on_main("a/red.build.alpha"), "{said}");
    assert_eq!(tasks_filed(&w), 1, "no fix task: {said}");
}
