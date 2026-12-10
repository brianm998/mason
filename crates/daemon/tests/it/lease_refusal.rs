// SPDX-License-Identifier: GPL-3.0-or-later

//! #2198: under `[nodes] coordinator_only` a `mason run` that needs a class with limit 0 is
//! refused at once, naming the class, instead of queueing for ever. Without the switch a limit
//! of 0 is an owner's pause and the request waits, with the reason on its row. A request
//! already waiting when the switch goes on is refused on its next poll. No timing assertions:
//! every check is on an answer.

use crate::support::*;
use mason_daemon::sched::LeaseState;
use serde_json::{json, Value};
use std::sync::Arc;

fn call(d: &Arc<mason_daemon::Daemon>, method: &str, path: &str, body: Value) -> (u16, Value) {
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
                .header("x-mason-as", "owner")
                .body(if method == "GET" {
                    axum::body::Body::empty()
                } else {
                    axum::body::Body::from(body.to_string())
                })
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

fn coordinator(s: &Scratch, on: bool) {
    std::fs::write(
        s.config_dir.join("daemon.toml"),
        format!("[nodes]\ncoordinator_only = {on}\n"),
    )
    .unwrap();
}

fn request() -> Value {
    json!({"uses": {"test-suite": 1}, "label": "starpipe land", "origin": "agent",
           "cwd": "/work/star", "pid": std::process::id()})
}

#[test]
fn a_run_needing_a_zero_class_is_refused_by_name_under_coordinator_only() {
    let s = Scratch::new("true", json!({"steps": {}}));
    coordinator(&s, true);
    let d = s.start();
    d.broker.set_limit("test-suite", 0).unwrap();
    let (code, v) = call(&d, "POST", "/leases", request());
    assert_eq!(code, 409, "{v}");
    let why = v["error"].as_str().unwrap_or_default();
    assert!(why.contains("`test-suite`"), "{why}");
    assert!(why.contains("coordinator_only"), "{why}");
    assert_eq!(v["refused"], "coordinator_only", "{v}");
    // Another pipeline's request is refused the same way.
    let mut outside = request();
    outside["pipeline"] = json!("starpipe");
    let (code, v) = call(&d, "POST", "/leases", outside);
    assert_eq!(code, 409, "{v}");
    // Nothing was queued.
    assert!(d.broker.wait_view().leases.is_empty());
    // A class that can be granted still opens.
    let (code, v) = call(
        &d,
        "POST",
        "/leases",
        json!({"uses": {"compile": 1}, "label": "fmt", "origin": "agent"}),
    );
    assert_eq!(code, 200, "{v}");
    d.broker.lease_close(v["id"].as_u64().unwrap());
}

#[test]
fn without_the_switch_it_waits_with_its_reason_until_the_switch_goes_on() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    d.broker.set_limit("test-suite", 0).unwrap();
    let (code, v) = call(&d, "POST", "/leases", request());
    assert_eq!(code, 200, "{v}");
    let id = v["id"].as_u64().unwrap();
    let (_, p) = call(&d, "GET", &format!("/leases/{id}"), Value::Null);
    assert_eq!(p["state"], "waiting", "{p}");
    // The row of a lease that can never start says why.
    let row = d
        .broker
        .wait_view()
        .leases
        .iter()
        .find(|l| l.needs == "test-suite")
        .cloned()
        .expect("the lease is on the view");
    assert_eq!(row.reason, "can never start here: test-suite limit is 0");
    assert!(!row.holding);

    // The owner switches this Mac to coordinating only: the next poll ends the wait.
    coordinator(&s, true);
    let (code, p) = call(&d, "GET", &format!("/leases/{id}"), Value::Null);
    assert_eq!(code, 200, "{p}");
    assert_eq!(p["state"], "refused", "{p}");
    let why = p["error"].as_str().unwrap_or_default();
    assert!(
        why.contains("`test-suite`") && why.contains("coordinator_only"),
        "{why}"
    );
    assert!(matches!(d.broker.lease_poll(id), LeaseState::Gone));
}
