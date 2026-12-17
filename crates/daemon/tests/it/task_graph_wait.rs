// SPDX-License-Identifier: GPL-3.0-or-later

//! The task graph draws a diagnosis wait (#3059): a failed task that waits for another to land
//! gets a "wait" edge from that task, names the step it retries from, and lists it under `needs`.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use support::*;

fn file(d: &Arc<Daemon>, title: &str, body: &str, explored: bool) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: body.into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

fn graph(d: &Arc<Daemon>) -> mason_protocol::TaskGraphView {
    let w = d.world().unwrap();
    mason_daemon::task_graph_view::task_graph(&mason_daemon::views::Ctx::new(d, &w), "scratch")
}

/// `a` queued, `b` failed and parked by a diagnosis to wait for `a` and retry from `land`.
fn fixture() -> (Scratch, Arc<Daemon>, TaskId, TaskId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let a = file(&d, "the one waited for", "", false);
    let b = file(&d, "the one that failed", "", false);
    d.emit(EventKind::Admitted {
        task: b,
        entry: None,
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: b,
        reason: "boom".into(),
        class: None,
        cause: None,
    })
    .unwrap();
    assert_eq!(state_of(&d, b), State::Failed);
    d.store
        .add_diagnosis_wait(b.0, a.0, 1, 1, Some(r#"{"step":"land"}"#))
        .unwrap();
    (s, d, a, b)
}

#[test]
fn a_failed_task_waiting_for_another_has_a_wait_edge() {
    let (_s, d, a, b) = fixture();
    let g = graph(&d);
    let waits: Vec<_> = g.edges.iter().filter(|e| e.kind == "wait").collect();
    assert_eq!(waits.len(), 1, "{:?}", g.edges);
    assert_eq!((waits[0].from, waits[0].to), (a.0, b.0));
    let nb = g.nodes.iter().find(|n| n.id == b.0).expect("b is a card");
    assert!(
        nb.status_text.contains("then retries from land"),
        "{:?}",
        nb.status_text
    );
    assert!(nb.needs.iter().any(|n| n.id == a.0), "{:?}", nb.needs);
}

#[test]
fn the_wait_edge_goes_when_the_waited_for_task_lands() {
    // The daemon clears the wait when the task lands (`diagcause::pass_waits`).
    let (_s, d, _a, b) = fixture();
    assert!(graph(&d).edges.iter().any(|e| e.kind == "wait"));
    d.store.clear_diagnosis_wait(b.0).unwrap();
    assert!(graph(&d).edges.iter().all(|e| e.kind != "wait"));
}
