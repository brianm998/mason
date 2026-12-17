// SPDX-License-Identifier: GPL-3.0-or-later

//! #2918: a base-fix task is judged by its own head, never failed as "red on the base alone".

use crate::support;
use mason_daemon::landing::{
    failed_on_base_alone, fix_rung_applies, host_bound_elsewhere, red_reusable,
};
use mason_daemon::suites::OverRun;
use serde_json::json;
use std::time::Duration;
use support::lw::*;
use support::*;

const TOML: &str = r#"window = "2s"
max_size = 5
[[tier]]
name = "batch"
suites = ["integration"]
[on_red]
ladder = ["rerun-failed", "blame-by-author", "fix", "blame-by-impact", "bisect"]
"#;

/// The base is red on `known_red`; `green.integration` anywhere in the tree fixes it.
const CHECKS: &str = r#"#!/bin/sh
has() { [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }
if has green.integration; then echo "1..1"; echo "ok 1 - integration"; exit 0; fi
if [ -z "$1" ] || [ "$1" = known_red ]; then echo "1..1"; echo "not ok 1 - known_red"; exit 1; fi
echo "1..1"; echo "ok 1 - $1"; exit 0
"#;

fn world() -> W {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let definition = r#"schema = 1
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

[suite.integration]
command = "sh checks.sh"
rerun = "sh checks.sh {tests}"
parser = "tap"
min_tests = 1
level = "unit"
timeout = "4s"
"#;
    s.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", TOML),
            ("checks.sh", CHECKS),
            ("shared.txt", "base\n"),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    W { s, d }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

// (a) The fix task's batch is green on its own head: it lands and the freeze is cleared.
#[test]
fn a_fix_task_green_on_its_head_lands_and_clears_the_freeze() {
    let w = world();
    let t = w.task("fix", &[("x/green.integration", "1")]);
    w.d.store
        .set_freeze("scratch", "base red", Some(t.0), now_ms())
        .unwrap();
    wait_for_reporting(
        "the fix to land",
        240,
        || w.landed(t),
        || format!("{:?}", w.d.store.freezes().unwrap()),
    );
    wait_for_reporting(
        "the freeze to clear",
        60,
        || w.d.store.freezes().unwrap().is_empty(),
        || format!("{:?}", w.d.store.freezes().unwrap()),
    );
}

// (b) A red with no failed check (a flake that passed on rerun) has no fix rung.
#[test]
fn a_flaky_red_that_passed_its_rerun_skips_the_fix_rung() {
    let mut vr = OverRun::default();
    assert!(!fix_rung_applies(&vr));
    vr.green = true;
    assert!(!fix_rung_applies(&vr));
    vr.green = false;
    vr.failed.insert("windows-check".into());
    assert!(fix_rung_applies(&vr));
}

// (c) A Windows-only check cannot be read on a non-Windows host.
#[test]
fn a_windows_check_has_no_reading_on_this_host() {
    let names = vec!["windows-check".to_string()];
    assert_eq!(host_bound_elsewhere(names.iter()), !cfg!(windows));
    let others = vec!["cargo-workspace".to_string()];
    assert!(!host_bound_elsewhere(others.iter()));
}

// (d) No stale verdict is reused while a freeze has a fix task.
#[test]
fn a_red_is_not_reused_while_a_fix_task_holds_the_freeze() {
    assert!(!red_reusable(Some(2854)));
    assert!(red_reusable(None));
}

// (e) A task failed by the base-alone verdict is the one that goes back to landing.
#[test]
fn a_task_failed_on_the_base_alone_is_recognised_for_requeue() {
    assert!(failed_on_base_alone(
        "batch #1578: the failing checks are red on the base alone: windows-check; evidence: x"
    ));
    assert!(!failed_on_base_alone("landing failed: something else"));
}
