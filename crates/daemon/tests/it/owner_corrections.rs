// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2101: the owner's corrections are kept in the store, outlive the task, and all of them
//! since the last review reach the review's `corrections.json`. No timing assertions.

use crate::support::*;
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::{attention, review, Daemon};
use serde_json::{json, Value};
use std::sync::Arc;

const DAY: u64 = 24 * 3_600_000;
const OWN: &str = "[self]\nholds = \"review\"\nmax_open = 50\nper_week = 50\nmax_steps = 500\n";

fn start() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", OWN);
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn post(d: &Arc<Daemon>, path: String, body: Value) -> (u16, Value) {
    let d = d.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", "brian")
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

/// The facts of a fresh review: `corrections.json`.
fn corrections_of(d: &Arc<Daemon>) -> Value {
    let task = review::file(d, now_ms()).unwrap();
    let wt = tempfile::tempdir().unwrap();
    sh(wt.path(), &["init", "-q", "-b", "main"]);
    review::write_facts(d, task, wt.path()).unwrap();
    let text = std::fs::read_to_string(wt.path().join(review::FACTS_DIR).join("corrections.json"))
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn texts(facts: &Value, kind: &str) -> Vec<String> {
    facts["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == kind)
        .map(|i| i["text"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_retry_note_survives_the_task_directory_and_reaches_the_corrections() {
    let (_s, d) = start();
    let t = file_task(&d, "Noted");
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: t,
        reason: "red".into(),
        class: None,
        cause: None,
    })
    .unwrap();
    let (code, body) = post(
        &d,
        format!("/tasks/{}/retry", t.0),
        json!({"to": "develop", "restart": true, "message": "use the hang guard"}),
    );
    assert_eq!(code, 200, "{body}");
    // What landing does: the task's directory, and with it the notes file, goes.
    let _ = std::fs::remove_dir_all(d.task_dir(t));
    assert!(mason_daemon::ownernotes::list(&d.task_dir(t)).is_empty());
    let rows = d.store.interventions(0).unwrap();
    assert!(rows.iter().any(|r| r.kind == "retry_note"
        && r.task == Some(t.0)
        && r.reason == "use the hang guard"));
    let facts = corrections_of(&d);
    assert_eq!(texts(&facts, "retry_note"), vec!["use the hang guard"]);
}

#[test]
fn a_cancel_reason_is_stored() {
    let (_s, d) = start();
    let t = file_task(&d, "Unwanted");
    let (code, body) = post(
        &d,
        format!("/tasks/{}/cancel", t.0),
        json!({"reason": "not worth doing"}),
    );
    assert_eq!(code, 200, "{body}");
    let rows = d.store.interventions(0).unwrap();
    assert!(rows.iter().any(|r| r.kind == "cancel_reason"
        && r.task == Some(t.0)
        && r.reason == "not worth doing"));
    assert_eq!(
        texts(&corrections_of(&d), "cancel_reason"),
        vec!["not worth doing"]
    );
}

#[test]
fn a_correction_from_two_days_ago_is_read_and_one_from_before_the_window_is_not() {
    let (_s, d) = start();
    let t = file_task(&d, "Old");
    let now = now_ms();
    for (age, why) in [(2 * DAY, "two days old"), (10 * DAY, "ten days old")] {
        d.store
            .record_intervention(
                "retry_note",
                Some(t.0),
                "scratch",
                "brian",
                "develop",
                why,
                now - age,
            )
            .unwrap();
    }
    // The first review's window is seven days; a one-day read would have missed both.
    assert_eq!(
        texts(&corrections_of(&d), "retry_note"),
        vec!["two days old"]
    );
}
