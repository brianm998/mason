// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! The owner's request to pay a debt (`POST /debts/{id}/run`, the monitor's `PayDebt`) files a repay
//! task and answers at once, so a payment that takes hours holds no worker of the request pool;
//! debts a landing queued are still paid in order on the `debt-pay` thread. Every wait here is bounded only so a regression cannot hang the suite; none
//! of them checks how long anything took.

use crate::support;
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

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 3
level = "unit"
"#;

fn http(d: &Arc<mason_daemon::Daemon>, method: &str, path: &str) -> Value {
    let d = d.clone();
    let (method, path) = (method.to_string(), path.to_string());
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

fn pay_cmd(d: &Arc<mason_daemon::Daemon>, debt: u64) -> Value {
    let cmd = mason_protocol::Command {
        id: format!("pay-{debt}"),
        actor: "brian".into(),
        body: Some(mason_protocol::command::Body::PayDebt(
            mason_protocol::DebtRef { debt },
        )),
        ..Default::default()
    };
    let r = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(mason_daemon::ws::run_command(d, cmd));
    assert!(r.ok, "{}", r.error);
    serde_json::from_str(&r.json).unwrap()
}

#[test]
fn owner_requests_are_queued_and_answered_at_once_then_paid_in_order() {
    let flag = tempfile::tempdir().unwrap();
    let flag_file = flag.path().join("go");
    let checks = format!(
        "#!/bin/sh\nwhile [ ! -f {} ] && kill -0 {owner} 2>/dev/null; do sleep 0.1; done\necho 1..3\necho ok 1 - a\necho ok 2 - b\necho ok 3 - c\n",
        flag_file.display(), owner = std::process::id()
    );
    let s = Scratch::new("false", json!({"steps": {}}));
    s.push_files(
        &[(".mason/mason.toml", DEF), ("checks.sh", &checks)],
        "setup",
    );
    // No hourly debt pass: it would settle these debts mid-test.
    let d = s.start_with(|c| c.debt_interval = std::time::Duration::ZERO);
    let ids: Vec<u64> = (1..=4)
        .map(|t| {
            d.store
                .add_debt(t, "scratch", "suite:checks", "owed", "brian", false, t)
                .unwrap()
        })
        .collect();
    // The first payment is under way and held at the flag.
    assert!(d.debt_pay_queue.enqueue(ids[0]));
    // The list says "running" only once the payment has marked itself, later than is_current.
    wait_for("the first payment to show as running", 60, || {
        let l = http(&d, "GET", "/debts?open=1&project=");
        l["debts"].as_array().is_some_and(|a| {
            a.iter()
                .any(|x| x["id"] == json!(ids[0]) && x["state"] == json!("running"))
        })
    });
    // Two debts wait on the thread's queue, as a landing queues them.
    assert!(d.debt_pay_queue.enqueue(ids[1]));
    assert!(d.debt_pay_queue.enqueue(ids[2]));
    // A request over HTTP files a repay task and answers while the first payment is held; so does
    // the monitor's, and a second request names the task that is open (#3119).
    let a = http(&d, "POST", &format!("/debts/{}/run", ids[3]));
    let task = a["repay_task"].as_u64().expect("a repay task id");
    assert_eq!(a["filed"], json!(true), "{a}");
    let b = pay_cmd(&d, ids[3]);
    assert_eq!(b["repay_task"], json!(task), "{b}");
    assert_eq!(b["filed"], json!(false), "{b}");
    // The API still answers, and the list says where each debt waits.
    let st = http(&d, "GET", "/status");
    assert!(st.is_object(), "{st}");
    let list = http(&d, "GET", "/debts?open=1&project=");
    let state_of = |id: u64| {
        list["debts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == json!(id))
            .map(|x| x["state"].clone())
    };
    assert_eq!(state_of(ids[1]), Some(json!("queued to pay")), "{list}");
    assert_eq!(state_of(ids[0]), Some(json!("running")), "{list}");
    assert_eq!(
        state_of(ids[3]).map(|v| v == json!("queued to pay")),
        Some(false),
        "{list}"
    );
    // Let the payments go: every debt is paid.
    std::fs::write(&flag_file, "go").unwrap();
    wait_for("every debt to be paid", 120, || {
        ids[..3]
            .iter()
            .all(|id| d.store.debt(*id).unwrap().unwrap().status == "paid")
    });
    // A debt is marked paid before the thread takes it off its queue: wait for the queue to empty.
    wait_for("the payment queue to empty", 120, || {
        d.debt_pay_queue.is_empty()
    });
    let again = http(&d, "POST", &format!("/debts/{}/run", ids[1]));
    assert_eq!(again["paid"], json!(true), "{again}");
    let gone = http(&d, "POST", "/debts/99999/run");
    assert_eq!(gone["detail"], json!("no such debt"), "{gone}");
}
