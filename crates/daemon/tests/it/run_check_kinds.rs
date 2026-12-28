// SPDX-License-Identifier: GPL-3.0-or-later

//! #1669: `run_check` names `build` and `unit`. A suite whose `check` key names one runs under
//! that name only, narrowed to the change; no other suite (the exit scripts, the `it` binary of a
//! project's full check) runs in either.

use crate::support;
use mason_core::*;
use mason_daemon::http::render_logs;
use serde_json::{json, Value};
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[resource.test-small]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1, test-suite = 1 }
suites = ["full", "exits"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.full]
command = "echo RAN-FULL; printf '1..1\\nok 1\\n'"
dev_command = "echo RAN-FULL-DEV {tests_for_change}; printf '1..1\\nok 1\\n'"
parser = "tap"
min_tests = 1
level = "unit"

[suite.exits]
command = "echo RAN-EXIT-SCRIPTS; printf '1..1\\nok 1\\n'"
parser = "tap"
min_tests = 1
level = "unit"

CHECK_SUITES
[binding.unit]
when = ["development", "test_step"]

[impact]
"crates/**" = ["full", "exits", "cargo-build", "cargo-unit"]
"#;

const CHECK_SUITES: &str = r#"[suite.cargo-build]
check = "build"
command = "echo RAN-BUILD-WHOLE; printf '1..1\\nok 1\\n'"
dev_command = "echo RAN-BUILD {packages}; printf '1..1\\nok 1\\n'"
parser = "tap"
min_tests = 1
level = "check"

[suite.cargo-unit]
check = "unit"
command = "echo RAN-UNIT-WHOLE; printf '1..1\\nok 1\\n'"
dev_command = "echo RAN-UNIT {tests_for_change}; printf '1..1\\nok 1\\n'"
parser = "tap"
min_tests = 1
level = "check"
"#;

const COMMIT: &str = "git add -A && git -c user.name=t -c user.email=t@t commit -qm change";

/// Two unrelated crates; `pk` has a library and a directory test target `it` with two modules.
fn files(def: &str) -> Vec<(String, String)> {
    let pkg =
        |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    vec![
        (".mason/mason.toml".into(), def.into()),
        (
            "Cargo.toml".into(),
            "[workspace]\nmembers = [\"crates/pk\", \"crates/other\"]\nresolver = \"2\"\n".into(),
        ),
        ("crates/pk/Cargo.toml".into(), pkg("pk")),
        ("crates/pk/src/lib.rs".into(), String::new()),
        (
            "crates/pk/tests/it/main.rs".into(),
            "mod alpha;\nmod beta;\n".into(),
        ),
        ("crates/pk/tests/it/alpha.rs".into(), String::new()),
        ("crates/pk/tests/it/beta.rs".into(), String::new()),
        ("crates/other/Cargo.toml".into(), pkg("other")),
        ("crates/other/src/lib.rs".into(), String::new()),
        (".gitignore".into(), "Cargo.lock\ntarget\n".into()),
    ]
}

/// The task's logs after its develop step made `edit`, called `run_check` once per name in
/// `names`, and submitted.
fn run(def: &str, edit: &str, names: &[&str]) -> String {
    run_files(files(def), edit, names)
}

/// [`run`] over a project of the files `owned`.
fn run_files(owned: Vec<(String, String)>, edit: &str, names: &[&str]) -> String {
    let mut turns = vec![json!({"sh": format!("{edit} && {COMMIT}")})];
    for n in names {
        turns.push(json!({"call": {"tool": "run_check", "args": {"name": n}}}));
    }
    turns.push(
        json!({"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}),
    );
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": vec![Value::Array(turns)]}}),
    );
    let borrowed: Vec<(&str, &str)> = owned
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    s.push_files(&borrowed, "project setup");
    let d = s.start();
    let t = file_task_as(
        &d,
        "Kinds",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 120);
    render_logs(&d, t.0)
}

/// The agent's own turn and the runs of the check suites (`-check-cargo-...`), not the test step
/// that follows its submission, whose suites (`full`, `exits`) the checks must not run.
fn checks_only(logs: &str) -> String {
    logs.split("=== step run")
        .filter(|b| {
            let head = b.lines().next().unwrap_or_default();
            head.contains("[t0r0-1]") || head.contains("-check-cargo-")
        })
        // A block ends at the next line that opens another section of the logs.
        .map(|b| b.split("\n=== ").next().unwrap_or(b))
        .collect::<Vec<_>>()
        .join("=== step run")
}

fn mapped() -> String {
    DEF.replace("CHECK_SUITES\n", CHECK_SUITES)
}

#[test]
fn build_on_one_crate_builds_that_crate_only_and_runs_no_test() {
    let logs = run(&mapped(), "echo '// x' >> crates/pk/src/lib.rs", &["build"]);
    assert!(logs.contains("RAN-BUILD -p pk"), "{logs}");
    assert!(!logs.contains("-p other"), "{logs}");
    // The test step runs the exit scripts later; only the check's own lines count. The check
    // reports a verdict.
    let only = checks_only(&logs);
    assert!(only.contains("check build: PASSED"), "{logs}");
    for not in ["RAN-UNIT", "RAN-FULL", "RAN-EXIT-SCRIPTS"] {
        assert!(!only.contains(not), "{not} in {logs}");
    }
}

#[test]
fn unit_runs_the_crates_lib_tests_and_no_exit_script() {
    let logs = run(&mapped(), "echo '// x' >> crates/pk/src/lib.rs", &["unit"]);
    assert!(logs.contains("RAN-UNIT -p pk --lib"), "{logs}");
    assert!(!logs.contains("--test it"), "{logs}");
    assert!(!logs.contains("RAN-BUILD"), "{logs}");
    let only = checks_only(&logs);
    assert!(only.contains("check unit: PASSED"), "{logs}");
    for not in ["RAN-BUILD", "RAN-FULL", "RAN-EXIT-SCRIPTS"] {
        assert!(!only.contains(not), "{not} in {logs}");
    }
}

#[test]
fn a_change_under_tests_it_makes_unit_run_those_it_modules_only() {
    let logs = run(
        &mapped(),
        "echo '// x' >> crates/pk/tests/it/alpha.rs",
        &["unit"],
    );
    assert!(logs.contains("--test it"), "{logs}");
    assert!(logs.contains("alpha::"), "{logs}");
    assert!(!logs.contains("beta::"), "{logs}");
}

#[test]
fn an_unknown_name_runs_nothing_and_a_project_with_no_mapping_is_as_before() {
    // No `check` suite: `build` and `unit` are unknown names, and `tests` still runs as before.
    let bare = DEF
        .replace("CHECK_SUITES\n", "")
        .replace(r#", "cargo-build", "cargo-unit"]"#, "]");
    let logs = run(
        &bare,
        "echo '// x' >> crates/pk/src/lib.rs",
        &["build", "unit", "bogus", "tests"],
    );
    assert!(logs.contains("RAN-FULL-DEV"), "{logs}");
    assert!(!logs.contains("RAN-BUILD"), "{logs}");
    assert!(!logs.contains("RAN-UNIT"), "{logs}");
    // With a mapping an unknown name is still unknown.
    let logs = run(&mapped(), "echo '// x' >> crates/pk/src/lib.rs", &["bogus"]);
    let only = checks_only(&logs);
    assert!(
        !only.contains("RAN-BUILD") && !only.contains("RAN-UNIT"),
        "{logs}"
    );
}

/// A check's suite that declares `uses` holds that, not the test step's `test-suite` and
/// `compile`; `MASON_HELD` says what each run holds.
#[test]
fn a_check_suite_holds_only_what_it_declares() {
    let def = mapped()
        .replace(
            "RAN-BUILD {packages}",
            "RAN-BUILD {packages} HELD=$MASON_HELD",
        )
        .replace(
            "RAN-UNIT {tests_for_change}",
            "RAN-UNIT {tests_for_change} HELD=$MASON_HELD",
        )
        .replace(
            "check = \"build\"\n",
            "check = \"build\"\nuses = { compile = 1 }\n",
        )
        .replace("check = \"unit\"\n", "check = \"unit\"\nuses = {}\n");
    let logs = run(
        &def,
        "echo '// x' >> crates/pk/src/lib.rs",
        &["build", "unit"],
    );
    let held = |tag: &str| {
        logs.lines()
            .find_map(|l| l.split_once(tag).map(|(_, h)| h.trim().to_string()))
            .unwrap_or_else(|| panic!("no {tag} line in {logs}"))
    };
    assert_eq!(held("RAN-BUILD -p pk HELD="), "compile", "{logs}");
    assert_eq!(held("RAN-UNIT -p pk --lib HELD="), "", "{logs}");
}

/// A pick of more names than one argument holds: the check sends the whole target instead.
#[test]
fn a_check_that_picks_too_many_names_sends_a_command_under_the_limit() {
    // 560 modules of 200-byte names, all changed but `beta`, are over 96 KiB of filters.
    let mods: Vec<String> = (0..560)
        .map(|i| format!("m{i:03}_{}", "x".repeat(195)))
        .collect();
    let def = mapped().replace(
        "echo RAN-UNIT {tests_for_change}; printf '1..1\\\\nok 1\\\\n'",
        "f() { echo LEN=$(echo $* | wc -c); echo PICKED $* | cut -c1-80; \
         printf '1..1\\\\nok 1\\\\n'; }; f {tests_for_change}",
    );
    let mut owned = files(&def);
    let main: String = mods.iter().map(|m| format!("mod {m};\n")).collect();
    for (path, text) in &mut owned {
        if path == "crates/pk/tests/it/main.rs" {
            text.push_str(&main);
        }
    }
    owned.extend(
        mods.iter()
            .map(|m| (format!("crates/pk/tests/it/{m}.rs"), String::new())),
    );
    let logs = run_files(
        owned,
        "for f in crates/pk/tests/it/m[0-9]*.rs; do echo '// x' >> $f; done",
        &["unit"],
    );
    let len: usize = logs
        .lines()
        .find_map(|l| l.split_once("LEN=")?.1.trim().parse().ok())
        .unwrap_or_else(|| panic!("no LEN line in {logs}"));
    assert!(len <= 96 * 1024, "{len}");
    assert!(logs.contains("PICKED -p pk --test it"), "{logs}");
    assert!(
        logs.contains("so these run whole: -p pk --test it"),
        "{logs}"
    );
}
