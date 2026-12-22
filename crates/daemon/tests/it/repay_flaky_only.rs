// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3534: a repay run that is cut off and whose only named failure passes on its rerun is made
//! again from the test step, never sent to develop, and the task parks after two retries. The
//! suite's own time limit cuts the run; nothing here checks how long anything took.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

const DEF: &str = r#"schema = 1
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
suites = ["checks"]
on_red = "develop"
max_rounds = 4
next = "land"
uses = { compile = 1 }

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
rerun = "sh rerun.sh {tests}"
parser = "tap"
min_tests = 1
level = "unit"
timeout = "4s"
"#;

fn pay(d: &Arc<Daemon>, debt: u64) -> Value {
    let d = d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/debts/{debt}/run"))
                .header("content-type", "application/json")
                .header("x-mason-as", "brian")
                .body(axum::body::Body::from("{}"))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        })
}

#[test]
fn a_flaky_only_round_is_retried_from_test_and_parks_after_the_limit() {
    let s = Scratch::new("false", json!({"steps": {}}));
    let runs = s.root.path().join("runs");
    // Names one failure, then never ends: the time limit cuts it.
    let checks = format!(
        "#!/bin/sh\necho run >> '{}'\necho 1..3\necho ok 1 - alpha\necho 'not ok 2 - hello'\n\
         exec sleep 600\n",
        runs.display()
    );
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", &checks),
            ("rerun.sh", "echo 1..1\necho ok 1 - hello\n"),
        ],
        "project setup",
    );
    let d = s.start_with(|c| c.auto_retry_delays = vec![]);
    let debt = d
        .store
        .add_debt(1, "scratch", "suite:checks", "owed", "brian", false, 1)
        .unwrap();
    let a = pay(&d, debt);
    let t = TaskId(a["repay_task"].as_u64().unwrap());
    wait_state(&d, t, State::Failed, 180);
    assert_eq!(steps_run(&d, t), vec!["test"]);
    let why = task_of(&d, t).failure.unwrap_or_default();
    let made = std::fs::read_to_string(&runs).unwrap().lines().count();
    assert_eq!(made, 3, "{why}");
    assert_eq!(d.store.debt(debt).unwrap().unwrap().status, "open");
    assert!(why.starts_with("parked: 3 repay runs"), "{why}");
    assert!(why.contains("checks: hello"), "{why}");
}
