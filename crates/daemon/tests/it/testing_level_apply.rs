// SPDX-License-Identifier: GPL-3.0-or-later

//! #3303: the test step and the landing batch obey a task's testing level. The batch runs the
//! widest effective level of its members, a `none` or `smoke` task owes the full test as a debt,
//! and the step says the effective level and why. No timing assertions.

use crate::support::*;
use mason_core::testing_level::{Testing, TestingLevel as L};
use mason_core::{State, TrustSource};
use mason_daemon::scope::{member_levels, step_line, wants_for, widest_level, Wants};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn filed(level: L) -> Testing {
    Testing {
        level,
        exact: false,
        filed: true,
    }
}

fn started() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn call(d: &Arc<Daemon>, method: &str, path: String, body: Value) -> (u16, Value) {
    let d = d.clone();
    let method = method.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method(method.as_str())
                .uri(path)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

fn add(d: &Arc<Daemon>, title: &str, extra: Value) -> u64 {
    let mut b = json!({"project": "scratch", "title": title, "body": "x", "proposed": true});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    let (c, a) = call(d, "POST", "/tasks".into(), b);
    assert_eq!(c, 200, "{a}");
    a["task"].as_u64().unwrap()
}

#[test]
fn batch_runs_the_widest_member_level() {
    let w = Wants::default();
    let level = |m: &[Testing]| widest_level(m, &w).map(|e| e.level);
    // Nobody filed a level: selected as always.
    assert_eq!(level(&[Testing::default(), Testing::default()]), None);
    assert_eq!(level(&[filed(L::None), filed(L::Smoke)]), Some(L::Smoke));
    // A member that filed nothing counts as medium and holds the batch there.
    assert_eq!(
        level(&[filed(L::Smoke), Testing::default()]),
        Some(L::Medium)
    );
    assert_eq!(level(&[filed(L::Smoke), filed(L::Full)]), Some(L::Full));
    // The union change widens every filed member, never narrows one.
    let wide = Wants {
        c0: Some("crates/core/src/a.rs".into()),
        whole: None,
    };
    let each: Vec<L> = member_levels(&[filed(L::None), filed(L::Full), Testing::default()], &wide)
        .iter()
        .map(|e| e.level)
        .collect();
    assert_eq!(each, vec![L::Medium, L::Full, L::Medium]);
}

#[test]
fn a_smoke_task_records_a_debt_for_the_full_test() {
    let (_s, d) = started();
    let smoke = add(&d, "S", json!({"testing": "smoke"}));
    let medium = add(&d, "M", json!({}));
    let id = mason_daemon::suites::ensure_level_debt(&d, mason_core::TaskId(smoke), L::Smoke, None)
        .expect("a debt");
    let open = d.store.debts(Some(smoke), true).unwrap();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].id, id);
    assert_eq!(open[0].scope, mason_daemon::suites::LEVEL_TESTS);
    assert!(open[0].reason.contains("smoke"), "{}", open[0].reason);
    // Once only, and a medium task owes nothing.
    assert_eq!(
        mason_daemon::suites::ensure_level_debt(&d, mason_core::TaskId(smoke), L::Smoke, None),
        Some(id)
    );
    assert_eq!(d.store.debts(Some(smoke), true).unwrap().len(), 1);
    assert!(d.store.debts(Some(medium), true).unwrap().is_empty());
    // An override below what the selector wanted is a forced narrowing, in the debt's reason.
    let forced = add(
        &d,
        "F",
        json!({"testing": "none", "testing_override": true}),
    );
    mason_daemon::suites::ensure_level_debt(
        &d,
        mason_core::TaskId(forced),
        L::None,
        Some("full wanted, `Cargo.toml` is a manifest or build script"),
    )
    .unwrap();
    let r = &d.store.debts(Some(forced), true).unwrap()[0].reason;
    assert!(r.contains("forced narrowing"), "{r}");
}

#[test]
fn step_summary_names_the_effective_level_and_why() {
    let (s, d) = started();
    let t = add(&d, "S", json!({"testing": "smoke"}));
    let req = Testing::from_overrides(&d.store.task_overrides(t).unwrap());
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".mason")).unwrap();
    std::fs::write(
        dir.path().join(".mason/tiers.toml"),
        "[[rule]]\ntier = \"C0\"\npaths = [\"crates/landing/src/**\"]\nreason = \"landing\"\n",
    )
    .unwrap();
    let paths = vec!["crates/landing/src/lib.rs".to_string()];
    let line = step_line(req, &wants_for(dir.path(), &paths)).unwrap();
    assert_eq!(
        line,
        "testing level: filed smoke, widened to medium: C0 code in crates/landing/src/lib.rs"
    );
    // The task says it too, once the step wrote it; a task that filed none says nothing.
    let tdir = d.cfg.task_dir(t);
    std::fs::create_dir_all(&tdir).unwrap();
    std::fs::write(tdir.join(mason_daemon::suites::LEVEL_FILE), &line).unwrap();
    let (c, v) = call(&d, "GET", format!("/tasks/{t}"), json!(null));
    assert_eq!(c, 200, "{v}");
    assert_eq!(v["testing"]["effective"], line.as_str());
    let plain = add(&d, "P", json!({}));
    let none = Testing::from_overrides(&d.store.task_overrides(plain).unwrap());
    assert_eq!(step_line(none, &wants_for(dir.path(), &paths)), None);
    drop(s);
}

/// `guards` needs nothing and reds while `crates/x/bad.txt` exists; `slow` holds a slot.
const DEF: &str = r#"schema = 1
start = "develop"

[resource.test-suite]
count = 2

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { test-suite = 1 }
suites = ["slow", "guards"]
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.slow]
command = "echo ran >> GDIR/slow; echo 'PASS slow'"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
uses = { test-suite = 1 }

[suite.guards]
command = "if [ -e crates/x/bad.txt ]; then echo red >> GDIR/guards; echo 'FAIL guards'; exit 1; else echo green >> GDIR/guards; echo 'PASS guards'; fi"
parser = "regex"
pass_regex = '^PASS (.+)$'
fail_regex = '^FAIL (.+)$'
min_tests = 1
level = "unit"
uses = {}

[binding.unit]
when = ["development", "test_step"]

[impact]
"crates/**" = ["slow", "guards"]
"#;

/// A task at `level` whose first change reds `guards` and whose second takes that back: the
/// test step must be red once and send it back, and never run the suite that holds a slot.
fn red_guard_sends_back(level: &str) {
    let g = tempfile::tempdir().unwrap();
    let turn = |change: &str| {
        json!([
            {"sh": format!("{change} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change")},
            {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
        ])
    };
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [
            turn("mkdir -p crates/x && echo a > crates/x/bad.txt"),
            turn("git rm -q crates/x/bad.txt && mkdir -p crates/x && echo a > crates/x/good.txt"),
        ]}}),
    );
    let def = DEF.replace("GDIR", &g.path().display().to_string());
    s.push_files(&[(".mason/mason.toml", def.as_str())], "project setup");
    let d = s.start_with(|c| c.env_retry = std::time::Duration::from_millis(200));
    let t = file_task_as(&d, "Guarded", "Do it.", true, TrustSource::Owner, false);
    d.store
        .set_task_override(t.0, "testing.level", level, "owner", 1)
        .unwrap();
    wait_state(&d, t, State::Landed, 240);
    let read = |n: &str| std::fs::read_to_string(g.path().join(n)).unwrap_or_default();
    assert!(read("guards").starts_with("red\n"), "{:?}", read("guards"));
    assert_eq!(read("slow"), "", "a suite that holds a slot ran at {level}");
    let line = std::fs::read_to_string(d.cfg.task_dir(t.0).join(mason_daemon::suites::LEVEL_FILE))
        .unwrap();
    assert_eq!(
        line,
        format!("testing level: {level}; run as they need nothing: guards")
    );
}

#[test]
fn a_smoke_task_still_runs_a_suite_that_needs_nothing() {
    red_guard_sends_back("smoke");
}

#[test]
fn a_none_task_still_runs_a_suite_that_needs_nothing() {
    red_guard_sends_back("none");
}

/// Writes what ran it and its arguments down, and passes one test.
const RUN: &str = r#"log="$1"; shift
echo "$*" >> "$log"
echo "test tests::quick ... ok"
"#;

/// A two-package workspace whose cargo suite narrows; `other` holds the regression set's test.
const CARGO_DEF: &str = r#"schema = 1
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
uses = { compile = 1 }
on_red = "develop"
max_rounds = 2
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.cargo-workspace]
command = "sh run.sh LOG whole"
dev_command = "sh run.sh LOG step {tests_for_change}"
narrow_packages = true
parser = "regex"
pass_regex = '^test (.+) \.\.\. ok$'
fail_regex = '^test (.+) \.\.\. FAILED$'
min_tests = 1
level = "unit"

[binding.unit]
when = ["development", "test_step"]

[impact]
"crates/**" = ["cargo-workspace"]
"#;

const BATCH: &str = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 1\n\
    [[tier]]\nname = \"batch\"\nsuites = [\"cargo-workspace\"]\n";

/// The argument lines a landed task's runs wrote, and its level line. `step` holds the narrowed
/// runs (`dev_command`, the test step's alone here), `whole` the runs of the whole suite.
struct Ran {
    step: Vec<String>,
    whole: Vec<String>,
    line: String,
}

/// Lands a task filed `full`, with the task overrides `more`, whose change is `edit`.
fn land_full(edit: &str, more: &[(&str, &str)]) -> Ran {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let go = dir.path().join("go");
    let wait = format!(
        "while [ ! -e {go} ]; do sleep 0.1; done && {edit} && git add -A && git -c user.name=t -c user.email=t@t commit -qm change",
        go = go.display()
    );
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [[
            {"sh": wait},
            {"call": {"tool": "submit_change", "args": {"summary": "change", "head": "$HEAD"}}}
        ]]}}),
    );
    let def = CARGO_DEF.replace("LOG", &log.display().to_string());
    let manifest = |name: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
    };
    let lib = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn quick() {}\n}\n";
    s.push_files(
        &[
            (".mason/mason.toml", &def),
            (".mason/landing.toml", BATCH),
            ("run.sh", RUN),
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"crates/pk\", \"crates/other\"]\nresolver = \"2\"\n",
            ),
            ("crates/pk/Cargo.toml", &manifest("pk")),
            ("crates/pk/src/lib.rs", lib),
            ("crates/other/Cargo.toml", &manifest("other")),
            ("crates/other/src/lib.rs", lib),
            (".gitignore", "Cargo.lock\ntarget\n"),
            (
                ".mason/regression-tests.txt",
                "-p other --lib -- tests::quick\n",
            ),
        ],
        "project setup",
    );
    let d = s.start();
    let t = file_task_as(&d, "Full", "Do it.", true, TrustSource::Owner, false);
    for (k, v) in [("testing.level", "full")].iter().chain(more) {
        d.store.set_task_override(t.0, k, v, "owner", 1).unwrap();
    }
    std::fs::write(&go, "").unwrap();
    wait_state(&d, t, State::Landed, 240);
    let ran = std::fs::read_to_string(&log).unwrap_or_default();
    let of = |who: &str| -> Vec<String> {
        ran.lines()
            .filter(|l| l.split(' ').next() == Some(who))
            .map(str::to_string)
            .collect()
    };
    Ran {
        step: of("step"),
        whole: of("whole"),
        line: std::fs::read_to_string(d.cfg.task_dir(t.0).join(mason_daemon::suites::LEVEL_FILE))
            .unwrap(),
    }
}

const EDIT_PK: &str = "echo '// x' >> crates/pk/src/lib.rs";

#[test]
fn a_task_filed_full_narrows_in_the_test_step_with_the_regression_set() {
    let r = land_full(EDIT_PK, &[]);
    assert_eq!(
        r.step,
        ["step -p pk --lib", "step -p other --lib -- tests::quick"]
    );
    assert_eq!(
        r.line,
        "testing level: full: selected tests now, everything at landing"
    );
}

#[test]
fn a_batch_with_a_full_member_runs_everything() {
    // The test step narrowed, so the only whole run is the batch's.
    let r = land_full(EDIT_PK, &[]);
    assert!(!r.step.is_empty());
    assert_eq!(r.whole.len(), 1, "{:?}", r.whole);
}

#[test]
fn a_level_widened_to_full_still_runs_whole() {
    // A migration has no measured pick, though the selection would name its package.
    let r = land_full("echo '// x' > crates/pk/src/migrations.rs", &[]);
    assert!(r.step.is_empty(), "{:?}", r.step);
    assert!(!r.whole.is_empty());
    assert_eq!(r.line, "testing level: full");
}

#[test]
fn full_with_override_still_runs_whole() {
    let r = land_full(EDIT_PK, &[("testing.override", "true")]);
    assert!(r.step.is_empty(), "{:?}", r.step);
    assert!(!r.whole.is_empty());
    assert_eq!(r.line, "testing level: full (override)");
}
