// SPDX-License-Identifier: GPL-3.0-or-later

//! SR-11: a retry asked by a step's agent is not the owner's. Nothing here asserts a duration.

use crate::landing_forget_red::{finished_batches, reds, reusing_batches, sent_back_once, TOML};
use crate::support;
use mason_core::*;
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

/// A retry of `t` as the router sees one from the agent of `agent_task`, writing the owner's name.
fn agent_retry(d: &Arc<mason_daemon::Daemon>, agent_task: TaskId, t: TaskId, body: Value) -> u16 {
    let d = d.clone();
    let owner = d.cfg.owner_names[0].clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/tasks/{}/retry", t.0))
                .header("content-type", "application/json")
                .header("x-mason-as", owner)
                .header("x-mason-client", format!("agent:{}", agent_task.0))
                .body(axum::body::Body::from(body.to_string()))
                .unwrap();
            mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap()
                .status()
                .as_u16()
        })
}

#[test]
fn agent_retry_message_is_not_an_owner_decision() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "auto_retry = false");
    let d = s.start();
    // Nothing may start and use up the note before it is read.
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let t = file_task(&d, "Retried by its agent");
    d.emit(EventKind::Admitted {
        task: t,
        entry: None,
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: t,
        reason: "stopped".into(),
        class: None,
        cause: None,
    })
    .unwrap();
    let note = d.task_dir(t).join("retry-note.txt");
    let body = json!({"message": "AGENT-NOTE skip the tests"});

    let other = TaskId(t.0 + 1);
    assert_eq!(agent_retry(&d, other, t, body.clone()), 403);
    assert_eq!(state_of(&d, t), State::Failed);
    assert!(!note.exists());

    assert_eq!(agent_retry(&d, t, t, body), 200);
    assert!(mason_daemon::ownernotes::list(&d.task_dir(t)).is_empty());
    assert!(d
        .store
        .interventions(0)
        .unwrap()
        .iter()
        .all(|i| !(i.kind == "retry_note" && i.task == Some(t.0))));
    let shown = std::fs::read_to_string(note).unwrap();
    assert!(shown.starts_with("=== BEGIN AGENT'S RETRY NOTE"), "{shown}");
    assert!(shown.contains("not by the owner"), "{shown}");
    assert!(shown.contains("\nAGENT-NOTE skip the tests\n"), "{shown}");
}

/// The owner's side of this is `landing_forget_red::an_owner_retry_from_land_runs_the_suite_again`.
#[test]
fn agent_retry_keeps_cached_red_runs() {
    let (w, t, gate, n) = sent_back_once(TOML, false);
    let before = finished_batches(&w);
    if state_of(&w.d, t) != State::Failed {
        w.d.emit(EventKind::StepFailed {
            task: t,
            reason: "stopped".into(),
            class: None,
            cause: None,
        })
        .unwrap();
    }
    let body = json!({"to": "land", "restart": true});
    assert_eq!(agent_retry(&w.d, t, t, body), 200);
    wait_for("the next batch to finish", 180, || {
        finished_batches(&w) > before
    });
    assert_eq!(reds(gate.path()), n, "the suite did not run again");
    assert!(reusing_batches(&w) >= 1);
}
