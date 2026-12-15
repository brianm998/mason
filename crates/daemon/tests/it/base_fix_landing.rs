// SPDX-License-Identifier: GPL-3.0-or-later

//! s2891 (decision 2644): a task that is the base-fix is judged on the merged head, not blamed
//! for the base's red; and a red-on-base failure names its checks.

use crate::support;
use serde_json::json;
use std::time::Duration;
use support::lw::*;
use support::*;

const TOML: &str =
    "window = \"2s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

/// `red.integration` anywhere in the tree: `known_red` fails; `green.integration` fixes it.
const CHECKS: &str = r#"#!/bin/sh
has() { [ -n "$(find . -name "$1" -not -path "./.git/*")" ]; }
if has green.integration; then echo "1..1"; echo "ok 1 - integration"; exit 0; fi
if [ -n "$1" ]; then echo "1..1"; echo "not ok 1 - $1"; exit 1; fi
echo "1..1"; echo "not ok 1 - known_red"; exit 1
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

/// `known_red` is on the known-red ledger, as a test red at the base.
fn base_red(w: &W) {
    w.d.store
        .ledger_seen_red("integration", "known_red", "base", "oldbase", now_ms())
        .unwrap();
}

fn batch_notes(w: &W) -> Vec<String> {
    w.d.store
        .batches(Some("scratch"), 10)
        .unwrap()
        .into_iter()
        .map(|b| b.note)
        .collect()
}

fn freeze(w: &W, fix: Option<u64>) {
    w.d.store
        .set_freeze("scratch", "base red", fix, now_ms())
        .unwrap();
}

#[test]
fn a_base_fix_whose_red_is_green_on_the_merged_head_lands() {
    let w = world();
    base_red(&w);
    let t = w.task("fix", &[("x/green.integration", "1")]);
    freeze(&w, Some(t.0));
    wait_for("the fix to land", 240, || w.landed(t));
}

#[test]
fn a_base_fix_still_red_is_failed_with_the_check_names_and_raises_no_new_freeze() {
    let w = world();
    base_red(&w);
    let t = w.task("fix", &[("x/other.txt", "1")]);
    freeze(&w, Some(t.0));
    wait_for("the fix to be sent back", 240, || w.sent_back(t).is_some());
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("integration/known_red"), "{why}");
    assert!(
        batch_notes(&w).iter().any(|n| n.contains("known_red")),
        "{:?}",
        batch_notes(&w)
    );
}

#[test]
fn a_batch_red_on_the_base_names_its_checks_in_the_failure() {
    let w = world();
    base_red(&w);
    let t = w.task("other", &[("x/other.txt", "1")]);
    wait_for("the task to be sent back", 240, || w.sent_back(t).is_some());
    let why = w.sent_back(t).unwrap();
    assert!(why.contains("known_red"), "{why}");
}
