// SPDX-License-Identifier: GPL-3.0-or-later

//! #2819: Land now says what will happen (frozen, red batch, a batch beside it), and on a queued
//! task its batch of one skips the suites (they become debts) without waiting for another
//! batch. Nothing here asserts a duration.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const NOW_TOML: &str =
    "window = \"600s\"\nmax_size = 5\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

fn checks(gate: &std::path::Path) -> String {
    let g = gate.display();
    format!("#!/bin/sh\necho \"$1\" >> {g}/ran\necho \"1..1\"\necho \"ok 1 - $1\"\n")
}

fn land_now(w: &W, t: TaskId) -> serde_json::Value {
    let d = w.d.clone();
    let owner = d.cfg.owner_names[0].clone();
    let path = format!("/tasks/{}/land-now", t.0);
    let (code, body) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", owner)
                .body(axum::body::Body::from("{}"))
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (status, serde_json::from_slice(&bytes).unwrap_or_default())
        });
    assert_eq!(code, 200, "{body}");
    body
}

fn note(v: &serde_json::Value) -> String {
    v["note"].as_str().unwrap_or_default().to_string()
}

fn world_with_task() -> (W, TaskId, tempfile::TempDir) {
    let gate = tempfile::tempdir().unwrap();
    let script = checks(gate.path());
    let w = world(NOW_TOML, &[("checks.sh", &script)]);
    let t = w.task("one", &[("x/one.integration", "1")]);
    (w, t, gate)
}

#[test]
fn land_now_while_frozen_says_only_the_fix_lands() {
    let (w, t, _g) = world_with_task();
    w.d.store
        .set_freeze(
            "scratch",
            "red base",
            Some(9999),
            mason_daemon::daemon::now_ms(),
        )
        .unwrap();
    let v = land_now(&w, t);
    let n = note(&v);
    assert!(n.contains("frozen") && n.contains("#9999"), "{n}");
    assert!(!w.landed(t));
}

#[test]
fn land_now_on_a_red_batch_says_the_batch_is_red() {
    let (w, t, _g) = world_with_task();
    let id =
        w.d.store
            .add_batch("scratch", &t.0.to_string(), mason_daemon::daemon::now_ms())
            .unwrap();
    w.d.store
        .set_batch(id, "red", "", "", "integration red", "", false, 1)
        .unwrap();
    let n = note(&land_now(&w, t));
    assert!(n.contains("is red") && n.contains("split"), "{n}");
}

#[test]
fn land_now_on_a_queued_task_skips_the_suites_beside_another_batch() {
    let (w, t, gate) = world_with_task();
    // Another batch of the project is verifying, and stays so.
    w.d.store
        .add_batch("scratch", "99999", mason_daemon::daemon::now_ms())
        .unwrap();
    let n = note(&land_now(&w, t));
    assert!(n.contains("does not wait for batch"), "{n}");
    assert!(n.contains("lint and the build floor"), "{n}");
    wait_for("the task to land", 180, || w.landed(t));
    assert!(
        !std::fs::read_to_string(gate.path().join("ran"))
            .unwrap_or_default()
            .contains("integration"),
        "the suite was skipped"
    );
    let debts = w.d.store.debts(Some(t.0), true).unwrap();
    assert!(!debts.is_empty(), "its skipped suites are owed");
}

#[test]
fn land_now_with_no_other_batch_says_it_starts_at_once() {
    let (w, t, _g) = world_with_task();
    let n = note(&land_now(&w, t));
    assert!(n.contains("starts at once") && n.contains("debts"), "{n}");
}
