// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Decision 2461: a run that could not reach the network is nobody's red. On 2026-12-13 a build
//! node lost DNS and every failing check was recorded as known red at the base, with a fix task
//! each and a storm task for the exit scripts. These tests give the real cargo output (and an
//! exit-scripts log whose DNS lines are far above its last forty lines) to the filer and to a
//! task's test step, and check that an ordinary failure naming a host is still recorded.

use crate::support;
use mason_core::*;
use mason_daemon::basecheck::{record_red, Seen};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use support::*;

const CARGO_DNS: &str = "error: failed to get `base64` as a dependency of package `mason-adapter-api v0.1.0 (/x/crates/adapter-api)`\n\nCaused by:\n  failed to load source for dependency `base64`\n\nCaused by:\n  unable to update registry `crates-io`\n\nCaused by:\n  download of config.json failed\n\nCaused by:\n  curl failed\n\nCaused by:\n  [6] Couldn't resolve host name (Could not resolve host: index.crates.io)\n";

/// What a TAP check prints when its tool could not reach the network, then a failing test.
const NETWORK_CHECKS: &str = "#!/bin/sh\necho \"1..4\"\necho \"error: failed to get base64 as a dependency\" >&2\necho \"  unable to update registry crates-io\" >&2\necho \"  curl failed\" >&2\necho \"  [6] Couldn't resolve host name (Could not resolve host: index.crates.io)\" >&2\nfor i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45; do echo \"# padding $i\"; done\necho \"not ok 1 - a\"\necho \"ok 2 - b\"\necho \"ok 3 - c\"\necho \"ok 4 - d\"\nexit 1\n";
/// An ordinary failure whose message names a host.
const HOST_CHECKS: &str = "#!/bin/sh\necho \"1..4\"\necho \"not ok 1 - a # could not resolve host: example.test\"\necho \"ok 2 - b\"\necho \"ok 3 - c\"\necho \"ok 4 - d\"\nexit 1\n";

const DEFINITION: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
uses = { compile = 1, test-suite = 1 }
suites = ["checks"]
on_red = "develop"
max_rounds = 3
next = "land"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#;

fn commit(cmd: &str, msg: &str) -> Value {
    json!([
        {"sh": format!("{cmd} && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{msg}'")},
        {"call": {"tool": "submit_change", "args": {"summary": msg, "head": "$HEAD"}}}
    ])
}

fn start(checks: &str) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [commit("echo hi > hello.txt && echo x > u-$(basename \"$PWD\").txt", "change")]}}),
    );
    s.push_files(
        &[(".mason/mason.toml", DEFINITION), ("checks.sh", checks)],
        "project setup",
    );
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
        c.base_red_poll = Duration::from_millis(200);
        c.network_rerun = Duration::from_millis(20);
    });
    (s, d)
}

fn filed(d: &Arc<mason_daemon::Daemon>) -> Vec<String> {
    d.world()
        .unwrap()
        .tasks
        .values()
        .filter(|t| t.title.contains(" is red on ") || t.title.contains("storm"))
        .map(|t| t.title.clone())
        .collect()
}

fn seen<'a>(d: &Arc<mason_daemon::Daemon>, tail: &'a str) -> Seen<'a> {
    Seen {
        project: d.project_id_by_name("scratch").unwrap(),
        project_name: "scratch",
        task: 0,
        step: "exit-scripts",
        base: "aaaaaaaaaa01",
        cmd: "bash scripts/exit/run.sh",
        log_tail: tail,
        run: None,
        follows: None,
    }
}

/// An exit-scripts log: the DNS lines (per-script, `    | ` prefixed), then a long run of
/// scripts that never started.
fn exit_scripts_log() -> String {
    let mut log: String = CARGO_DNS.lines().map(|l| format!("    | {l}\n")).collect();
    for i in 0..60 {
        log.push_str(&format!("FAIL s{i} (not run: out of time)\n"));
    }
    log
}

#[test]
fn the_filer_records_nothing_and_files_nothing_for_an_exit_scripts_log_the_network_failed() {
    let (_s, d) = start(HOST_CHECKS);
    let names: Vec<String> = (0..12).map(|i| format!("s{i}")).collect();
    let log = exit_scripts_log();
    let out = record_red(&d, "exit-scripts", &seen(&d, &log), &names);
    assert_eq!(out.len(), 12);
    assert!(
        out.iter().all(|(_, f)| f.is_none()),
        "no fix, no storm task"
    );
    assert!(
        d.store.ledger().unwrap().is_empty(),
        "nothing in the ledger"
    );
    assert!(filed(&d).is_empty(), "{:?}", filed(&d));
    // The same names with an ordinary failure are recorded, as before.
    let out = record_red(
        &d,
        "exit-scripts",
        &seen(
            &d,
            "s1: could not resolve host: example.test (a test's own message)",
        ),
        &names[..1],
    );
    assert_eq!(out.len(), 1);
    assert_eq!(d.store.ledger().unwrap().len(), 1);
}

#[test]
fn a_check_red_for_want_of_the_network_is_not_recorded_filed_or_blamed_on_the_task() {
    let (_s, d) = start(NETWORK_CHECKS);
    let t = file_task_as(
        &d,
        "Offline",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the network failure to be noted", 180, || {
        d.task_dir(t).join("network-failure.txt").exists()
    });
    assert!(d.store.ledger().unwrap().is_empty(), "not known red");
    assert!(filed(&d).is_empty(), "{:?}", filed(&d));
    assert!(
        d.store.base_red(t.0).unwrap().is_none(),
        "not a base-red wait"
    );
    let develops = steps_run(&d, t).iter().filter(|s| *s == "develop").count();
    assert_eq!(develops, 1, "no send-back, no round spent");
    assert!(
        !d.net.all().is_empty(),
        "the outage is noted for the one alert"
    );
}

#[test]
fn an_ordinary_failure_that_names_a_host_is_still_known_red_with_a_fix_task() {
    let (_s, d) = start(HOST_CHECKS);
    let _t = file_task_as(&d, "Host", "Please do it.", true, TrustSource::Owner, false);
    wait_for("the ledger entry", 180, || {
        !d.store.ledger().unwrap().is_empty()
    });
    let ledger = d.store.ledger().unwrap();
    assert!(ledger.iter().any(|r| r.source == "base"), "{ledger:?}");
}
