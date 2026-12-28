// SPDX-License-Identifier: GPL-3.0-or-later

//! #3051: abandoning a batch in its fix rung stops the repair session at once and the batch ends
//! `abandoned`, with no further rung. The stop is driven through the abandon mark; nothing here
//! asserts a duration.
// `nix` is a Unix-only dependency, so this module is not built on Windows.
#![cfg(unix)]

use crate::support::{self, *};
use mason_core::*;
use serde_json::{json, Value};

/// A repair agent that records its pid and blocks until it is killed.
fn blocking_agent(pidfile: &std::path::Path) -> Value {
    json!([{"sh": format!("echo $$ > {}; exec sleep 600", pidfile.display())}])
}

fn alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

fn abandon_fixing(w: &support::lw::W, pidfile: &std::path::Path) -> (u64, TaskId, TaskId, i32) {
    let (a, b) = super::landing_fix_rung::pair(w, "left");
    wait_for("the repair session to start", 180, || pidfile.exists());
    let pid: i32 = loop {
        if let Ok(s) = std::fs::read_to_string(pidfile) {
            if let Ok(p) = s.trim().parse() {
                break p;
            }
        }
        std::thread::yield_now();
    };
    let id = super::landing_fix_rung::batch(w).id;
    let d = w.d.clone();
    let (code, body) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/batches/{id}/abandon"))
                .header("content-type", "application/json")
                .header("x-mason-as", d.cfg.owner_names[0].clone())
                .body(axum::body::Body::from(
                    json!({"reason": "stop the repair"}).to_string(),
                ))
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
                serde_json::from_slice::<Value>(&bytes).unwrap_or_default(),
            )
        });
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["phase"], "fixing", "{body}");
    assert!(
        body["note"].as_str().unwrap().contains("repair session"),
        "{body}"
    );
    (id, a, b, pid)
}

fn runs(w: &support::lw::W) -> Vec<Value> {
    std::fs::read_to_string(w.s.data_dir.join("landing-fix-runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn an_abandon_while_the_fix_agent_runs_stops_the_session_and_ends_the_batch_abandoned() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let w = super::landing_fix_rung::fixture_with(
        blocking_agent(&pidfile),
        false,
        false,
        // A session that ignored the stop would end here and fail the test, not hang it.
        "fix_timeout = \"60s\"",
    );
    let (id, a, b, pid) = abandon_fixing(&w, &pidfile);
    wait_for("the batch to end as abandoned", 90, || {
        w.d.store
            .batch(id)
            .unwrap()
            .is_some_and(|r| r.finished_at.is_some() && r.phase == "abandoned")
    });
    wait_for("the repair process to die", 60, || !alive(pid));
    assert!(!w.on_main("repair"));
    for t in [a, b] {
        assert_eq!(state_of(&w.d, t), State::Landing);
        assert!(w.sent_back(t).is_none(), "task {} was sent back", t.0);
        assert!(w.d.store.debts(Some(t.0), false).unwrap().is_empty());
    }
    assert!(!runs(&w).iter().any(|r| r["outcome"] == "fixed"));
}

#[test]
fn a_stopped_repair_is_recorded_as_stopped_not_still_red() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let w = super::landing_fix_rung::fixture_with(
        blocking_agent(&pidfile),
        false,
        false,
        // A session that ignored the stop would end here and fail the test, not hang it.
        "fix_timeout = \"60s\"",
    );
    let (id, _a, _b, _pid) = abandon_fixing(&w, &pidfile);
    wait_for("the batch to end as abandoned", 90, || {
        w.d.store
            .batch(id)
            .unwrap()
            .is_some_and(|r| r.finished_at.is_some())
    });
    let rows = runs(&w);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["outcome"], "stopped");
    assert!(
        rows[0]["detail"]
            .as_str()
            .unwrap()
            .contains("abandoned by the owner: stop the repair"),
        "{rows:?}"
    );
}
