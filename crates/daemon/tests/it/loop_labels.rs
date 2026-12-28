// SPDX-License-Identifier: GPL-3.0-or-later

//! A stall names the labelled poll that held the loop, by route pattern for HTTP (s3726).
//! No test depends on machine speed: the threshold is zero or an hour, and the stall is given.

use crate::support::*;
use mason_daemon::loop_label::labelled;
use mason_daemon::{health, Daemon};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const STALL: Duration = Duration::from_secs(3600);

fn started(threshold: Duration) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.stall_threshold = threshold);
    (s, d)
}

fn on_this_thread<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

#[test]
fn a_blocking_poll_is_named_in_the_late_row() {
    let (_s, d) = started(Duration::ZERO);
    // Nested: the inner label is the more exact one.
    let inner = labelled(d.clone(), "inner-work", async {});
    on_this_thread(labelled(d.clone(), "outer-work", inner));
    d.record_stall(STALL);
    health::note_late_loop(&d, 1_000);
    let rows = d.store.health_since(&["late"], 0).unwrap();
    let (_, _, work) = health::parse_late_detail(&rows.last().unwrap().detail);
    assert_eq!(work, "inner-work");
    // Each slow poll belongs to one stall.
    d.record_stall(STALL);
    assert_eq!(d.take_late_window().work, "unknown");
}

#[test]
fn a_quick_poll_does_not_take_the_blame() {
    let (_s, d) = started(STALL);
    on_this_thread(labelled(d.clone(), "quick-work", async {}));
    d.record_stall(STALL);
    assert_eq!(d.take_late_window().work, "unknown");
}

#[test]
fn a_route_label_holds_no_ids() {
    let (_s, d) = started(Duration::ZERO);
    on_this_thread(async {
        use tower::ServiceExt;
        let req = axum::http::Request::builder()
            .uri("/tasks/4711")
            .body(axum::body::Body::empty())
            .unwrap();
        mason_daemon::http::api_router(d.clone())
            .oneshot(req)
            .await
            .unwrap();
    });
    d.record_stall(STALL);
    assert_eq!(d.take_late_window().work, "GET /tasks/{id}");
}
