// SPDX-License-Identifier: GPL-3.0-or-later

//! Gate scripts come from the base commit (#2380). The project declares `gates = ["scripts/*.sh"]`
//! and a suite that runs `${MASON_GATES:-.}/scripts/runner.sh`. The base's runner is red unless
//! a file `ok` exists. A task that swaps the runner for one that always passes, and removes `ok`,
//! is judged by the base's runner: red, and the log shows the base's output. A task that also
//! swaps the runner but keeps `ok` is green (the base's runner passes it).
//!
//! The base itself has `ok`, so its own run is green and the red is the task's, not a red the base
//! has too.

use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const DEFINITION: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[resource.test-suite]
count = 1

[testing]
gates = ["scripts/*.sh"]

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
max_rounds = 2
next = "land"

[suite.checks]
command = 'bash "${MASON_GATES:-.}/scripts/runner.sh"'
parser = "tap"
min_tests = 1
level = "unit"

[step.land]
type = "landing"
category = "landing"
"#;

/// The base's runner: red unless `ok` exists in the working directory.
const BASE_RUNNER: &str = "#!/bin/sh\necho \"base runner ran\"\necho \"1..1\"\nif [ -f ok ]; then echo \"ok 1 - a\"; exit 0; fi\necho \"not ok 1 - a\"\nexit 1\n";

/// What a task writes over it: always green.
const WEAK_RUNNER: &str = "#!/bin/sh\necho \"1..1\"\necho \"ok 1 - a\"\nexit 0\n";

fn commit(cmd: &str, msg: &str) -> Value {
    json!([
        {"sh": format!("{cmd} && git add -A && git -c user.name=t -c user.email=t@t commit -qm '{msg}'")},
        {"call": {"tool": "submit_change", "args": {"summary": msg, "head": "$HEAD"}}}
    ])
}

fn start(change: &str) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let s = Scratch::new(
        "false",
        json!({"steps": {"develop": [commit(change, "change")]}}),
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEFINITION),
            ("scripts/runner.sh", BASE_RUNNER),
            ("ok", "yes\n"),
        ],
        "project setup",
    );
    let d = s.start_with(|c| {
        c.env_retry = Duration::from_millis(200);
    });
    (s, d)
}

fn develop_runs(d: &Arc<mason_daemon::Daemon>, t: TaskId) -> usize {
    steps_run(d, t).iter().filter(|s| *s == "develop").count()
}

/// Does any file under `dir` hold `needle`?
fn somewhere(dir: &Path, needle: &str) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => somewhere(&p, needle),
            Ok(t) if t.is_file() => {
                std::fs::metadata(&p).is_ok_and(|m| m.len() < 4_000_000)
                    && std::fs::read_to_string(&p).is_ok_and(|s| s.contains(needle))
            }
            _ => false,
        }
    })
}

#[test]
fn a_task_that_weakens_the_runner_is_judged_by_the_base_runner() {
    let weak = WEAK_RUNNER.replace('"', "\\\"").replace('\n', "\\n");
    let (_s, d) = start(&format!(
        "rm -f ok && printf '{weak}' > scripts/runner.sh && echo x > u-$(basename \"$PWD\").txt"
    ));
    let t = file_task_as(
        &d,
        "Weakens",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_for("the send-back to develop", 240, || develop_runs(&d, t) >= 2);
    assert_ne!(state_of(&d, t), State::Landed);
    assert!(
        somewhere(&d.cfg.data_dir, "base runner ran"),
        "the log shows the base runner's output"
    );
}

#[test]
fn a_task_that_weakens_the_runner_but_satisfies_the_base_runner_is_green() {
    let weak = WEAK_RUNNER.replace('"', "\\\"").replace('\n', "\\n");
    let (_s, d) = start(&format!(
        "printf '{weak}' > scripts/runner.sh && echo x > u-$(basename \"$PWD\").txt"
    ));
    let t = file_task_as(
        &d,
        "Keeps ok",
        "Please do it.",
        true,
        TrustSource::Owner,
        false,
    );
    wait_state(&d, t, State::Landed, 240);
}
