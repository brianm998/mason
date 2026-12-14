// SPDX-License-Identifier: GPL-3.0-or-later

//! A body that says "Start after #A" without `--after A` (#2672): the filing is answered with a
//! warning, and an agent that asks to explore again because #A has not landed parks the task
//! behind #A without counting the return.

use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn add(d: &Arc<Daemon>, body: Value) -> (u16, Value) {
    let d = d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri("/tasks")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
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

fn started() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

#[test]
fn filing_warns_and_strict_refuses() {
    let (_s, d) = started();
    let (c, a) = add(
        &d,
        json!({"project": "scratch", "title": "A", "body": "x", "proposed": true}),
    );
    assert_eq!(c, 200, "{a}");
    let a = a["task"].as_u64().unwrap();
    let body = format!("Why.\n\n**Coordinate.** Start after #{a} has landed.\n\n**Tests.** none\n");
    let (c, b) = add(
        &d,
        json!({"project": "scratch", "title": "B", "body": body}),
    );
    assert_eq!(c, 200, "{b}");
    assert!(
        b["warning"].as_str().unwrap().contains(&format!("#{a}")),
        "{b}"
    );
    let (c, b) = add(
        &d,
        json!({"project": "scratch", "title": "B2", "body": body, "after": [a]}),
    );
    assert_eq!(c, 200, "{b}");
    assert!(b["warning"].is_null(), "{b}");
    let (c, _) = add(
        &d,
        json!({"project": "scratch", "title": "B3", "body": body, "strict_after": true}),
    );
    assert_eq!(c, 400);
}

#[test]
fn an_exploration_request_naming_an_unlanded_task_parks_the_task() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    let a = file_task_as(&d, "A", "x", true, TrustSource::Owner, true);
    let reason = format!("This task should be held with --after {}", a.0);
    let explore = json!({"call": {"tool": "request_exploration", "args": {"reason": reason}}});
    std::fs::write(
        &s.script,
        json!({"steps": {"develop": [[explore]]}}).to_string(),
    )
    .unwrap();
    let body = format!("Why.\n\n**Coordinate.** Start after #{} has landed.\n", a.0);
    let b = file_task_as(&d, "B", &body, true, TrustSource::Owner, false);
    let mut held = false;
    for _ in 0..900 {
        if task_of(&d, b).blockers.contains(&a) {
            held = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(held, "B was never held behind A");
    let t = task_of(&d, b);
    assert_eq!(t.state, State::Queued);
    assert_eq!(t.explore_returns, 0);
}
