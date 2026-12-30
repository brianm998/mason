// SPDX-License-Identifier: GPL-3.0-or-later

//! A compile check that is no lint suite (`windows-check`: clippy on a Windows runner, so
//! backslash paths) is blamed on the task that changes the file its errors are in, without a
//! search (batch #2839 dissolved with "nothing pins the red of windows-check on a member").
//!
//! Real git, real suites, the real coordinator; no timing is asserted.

use crate::support::lw::W;
use crate::support::*;
use serde_json::json;
use std::time::Duration;

const LANDING: &str =
    "window = \"5s\"\nmax_size = 2\n[[tier]]\nname = \"batch\"\nsuites = [\"portability\"]\n";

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

[suite.portability]
command = "sh checks.sh"
parser = "regex"
pass_regex = '^\s*(Finished) '
fail_regex = '^error'
min_tests = 1
level = "portability"
"#;

const CHECKS: &str = r#"#!/bin/sh
if [ -f x/bad.rs ]; then
  printf '%s\n' 'error: function `in_dir` is never used' '    --> x\bad.rs:1:4' \
    'error: could not compile `x` due to 1 previous error'
  exit 101
fi
echo "    Finished dev profile"
"#;

#[test]
fn a_compile_red_with_backslash_paths_goes_to_the_task_that_changes_the_file() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            (".mason/landing.toml", LANDING),
            ("checks.sh", CHECKS),
        ],
        "project setup",
    );
    sh(&s.repo, &["fetch", "-q", "origin"]);
    let d = s.start_with(|c| c.env_retry = Duration::from_millis(200));
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let w = W { s, d };

    let bad = w.task("bad", &[("x/bad.rs", "1")]);
    let good = w.task("good", &[("x/good.txt", "2")]);
    wait_for("the fault to go back and the other to land", 240, || {
        w.sent_back(bad).is_some() && w.landed(good)
    });
    let why = w.sent_back(bad).unwrap();
    assert!(why.contains("evidence: lint file x/bad.rs"), "{why}");
    assert!(w.sent_back(good).is_none() && !w.landed(bad));
}
