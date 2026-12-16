// SPDX-License-Identifier: GPL-3.0-or-later

//! s2891 (decision 2644): a task that is the base-fix is judged on the merged head, not blamed
//! for the base's red. That a red-on-base failure names its checks is the unit test
//! `landing::base_red_names_tests`.

use crate::support;
use serde_json::json;
use std::time::Duration;
use support::lw::*;
use support::*;

/// The project's own ladder (.mason/landing.toml): the base-fix rule lives in the `fix` rung,
/// which the default ladder leaves out.
const TOML: &str = r#"window = "2s"
max_size = 5
[[tier]]
name = "batch"
suites = ["integration"]
[on_red]
ladder = ["rerun-failed", "blame-by-author", "fix", "blame-by-impact", "bisect"]
"#;

/// The base is red on `known_red`; `green.integration` anywhere in the tree fixes it. A
/// `still.red` instead leaves the merged head red on `still_red`, a red the base does not have
/// (a red the base has too is excused at the merge base and never reaches the fix rung). Asked
/// for any other test by name, the base passes it.
const CHECKS: &str = r#"#!/bin/sh
has() { [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }
if has green.integration; then echo "1..1"; echo "ok 1 - integration"; exit 0; fi
if has still.red; then echo "1..1"; echo "not ok 1 - still_red"; exit 1; fi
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
    let checks = CHECKS;
    s.push_files(
        &[
            (".mason/mason.toml", definition),
            (".mason/landing.toml", TOML),
            ("checks.sh", checks),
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

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .collect()
}

/// What a stuck wait shows: the batches, the freezes and the task.
fn report(w: &W, t: mason_core::TaskId) -> String {
    let batches: Vec<String> =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .map(|b| format!("#{} {} round {}: {}", b.id, b.phase, b.round, b.note))
            .collect();
    format!(
        "batches:\n{}\nfreezes: {:?}\n{}",
        batches.join("\n"),
        w.d.store.freezes().unwrap(),
        describe_task(&w.d, t)
    )
}

fn freeze(w: &W, fix: Option<u64>) {
    w.d.store
        .set_freeze("scratch", "base red", fix, now_ms())
        .unwrap();
}

#[test]
fn a_base_fix_whose_red_is_green_on_the_merged_head_lands() {
    let w = world();
    let t = w.task("fix", &[("x/green.integration", "1")]);
    freeze(&w, Some(t.0));
    wait_for_reporting("the fix to land", 240, || w.landed(t), || report(&w, t));
}

#[test]
fn a_base_fix_still_red_is_failed_with_the_check_names_and_raises_no_new_freeze() {
    let w = world();
    let t = w.task("fix", &[("x/still.red", "1")]);
    freeze(&w, Some(t.0));
    wait_for_reporting(
        "the fix to be sent back",
        240,
        || w.sent_back(t).is_some(),
        || report(&w, t),
    );
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("integration/still_red"), "{why}");
    assert!(
        batch_notes(&w)
            .iter()
            .any(|n| n.contains("integration/still_red")),
        "{:?}",
        batch_notes(&w)
    );
    // The freeze is the one set above: the task's red raised no new base freeze.
    let f = w.d.store.freezes().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0].reason, "base red", "{f:?}");
    assert_eq!(f[0].fix_task, Some(t.0), "{f:?}");
}
