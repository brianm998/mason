// SPDX-License-Identifier: GPL-3.0-or-later

//! A batch stacked on another runs "the base" at the unlanded merge commit of the batch ahead.
//! A red there is that batch's own: it must enter no known-red ledger, file no fix task and
//! never excuse the batch ahead, which landed its own fault that way (batch #2848, excused by
//! the entry #2849 wrote for it).
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support::lw::W;
use crate::support::*;
use serde_json::json;
use std::time::Duration;

const LANDING: &str = "window = \"1s\"\nmax_size = 1\nspeculate = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

const DEFINITION: &str = r#"schema = 1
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
"#;

/// Red in any tree with `x/bad.red`. The first run of such a tree (the verify run of the batch
/// ahead) waits, saying so, until `release` is there, at most five minutes.
fn checks(state: &str) -> String {
    format!(
        r#"#!/bin/sh
state="{state}"
if [ -f x/bad.red ]; then
  if [ ! -f x/two.txt ] && mkdir "$state/held" 2>/dev/null; then
    i=0
    while [ ! -f "$state/release" ] && [ "$i" -lt 1500 ]; do sleep 0.2; i=$((i + 1)); done
  fi
  echo "1..1"; echo "not ok 1 - known_red"; exit 1
fi
echo "1..1"; echo "ok 1 - known_red"
"#
    )
}

#[test]
fn a_red_at_the_unlanded_tree_of_the_batch_ahead_never_excuses_it() {
    let state = tempfile::tempdir().unwrap();
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let checks = checks(&state.path().display().to_string());
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            (".mason/landing.toml", LANDING),
            ("checks.sh", &checks),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let w = W { s, d };

    let bad = w.task("bad", &[("x/bad.red", "1")]);
    wait_for("the batch ahead to be in its suite", 240, || {
        state.path().join("held").exists()
    });
    let two = w.task("two", &[("x/two.txt", "2")]);
    // The stacked batch has judged its red, the base read included, once it waits.
    wait_for("the stacked batch to wait for the one ahead", 240, || {
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .filter(|b| b.tasks == two.to_string())
            .any(|b| {
                w.d.store
                    .batch_steps(b.id)
                    .unwrap()
                    .iter()
                    .any(|s| s.step == "waiting_ahead")
            })
    });
    assert!(
        w.d.store.ledger().unwrap().is_empty(),
        "{:?}",
        w.d.store.ledger().unwrap()
    );
    std::fs::write(state.path().join("release"), "").unwrap();

    wait_for("the fault to go back and the other to land", 240, || {
        (w.sent_back(bad).is_some() || w.landed(bad)) && w.landed(two)
    });
    assert!(!w.landed(bad) && !w.on_main("x/bad.red"));
    assert!(w.on_main("x/two.txt"));
    assert!(w.d.store.ledger().unwrap().is_empty());
    let fixes =
        w.d.world()
            .unwrap()
            .tasks
            .values()
            .filter(|t| t.title.starts_with("known_red fails on "))
            .count();
    assert_eq!(fixes, 0);
}
