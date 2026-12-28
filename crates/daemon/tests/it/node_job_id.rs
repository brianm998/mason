// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3306: the job id the coordinator makes for a `<suite>~ledger` re-run is one a node takes,
//! and every later `/node/jobs/{id}` call made with the same id finds the job. The node's own
//! router answers; the peer's fingerprint stands in for the mutual-TLS handshake.

use crate::support::*;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use mason_daemon::node_run::NodeJobId;
use mason_daemon::node_serve::{router, PeerFp};
use serde_json::{json, Value};
use tower::ServiceExt;

#[test]
fn a_ledger_run_starts_on_a_real_node_and_its_status_and_ack_find_it() {
    let s = Scratch::new("true", happy_script());
    // Scratch supplies idle CPU and ample disk. Keep the host's memory pressure
    // out of this node's admission decision too, without changing process-wide env.
    let d = s.start_with(|c| {
        c.node_memory = Some(mason_daemon::node_mem::Memory {
            pressure: Some(mason_daemon::node_mem::NORMAL_PRESSURE),
            swap_used_mb: Some(0),
        });
    });
    let fp = "f".repeat(64);
    d.node
        .add_coordinator(&fp, "coord", 1, None)
        .expect("the coordinator is paired");
    mason_daemon::node_serve::set_switch(&d, true, "test").unwrap();
    let sha = sh(&s.repo, &["rev-parse", "HEAD"]).trim().to_string();
    let mirror = d
        .node
        .jobs
        .mirror_path(&mason_daemon::node_run::fp16(&fp), "scratch");
    std::fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    sh(
        s.root.path(),
        &[
            "clone",
            "-q",
            "--bare",
            s.repo.to_str().unwrap(),
            mirror.to_str().unwrap(),
        ],
    );
    let run_id = "ledger3157-u1797710531504-cargo-workspace~ledger";
    let id = NodeJobId::for_run(run_id);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let call = |method: &str, path: &str, body: Option<Value>| -> (StatusCode, Value) {
        let app = router(d.clone()).layer(axum::Extension(PeerFp(fp.clone())));
        let req = Request::builder().method(method).uri(path);
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        rt.block_on(async {
            let r = app.oneshot(req).await.unwrap();
            let status = r.status();
            let bytes = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
    };
    let (st, v) = call(
        "POST",
        "/node/jobs",
        Some(json!({
            "id": id.as_str(), "project": "scratch", "sha": sha,
            "run": {"command": "true"}, "limit_s": 60, "lease_s": 300,
        })),
    );
    assert_eq!(st, StatusCode::CREATED, "the node refused the id: {v}");
    assert_eq!(v["job"]["id"], id.as_str());
    let r = try_wait_for_exact("the job to finish", 120, 100, || {
        let (st, v) = call("GET", &id.path(""), None);
        assert_eq!(st, StatusCode::OK, "status did not find the job: {v}");
        assert_eq!(v["job"]["id"], id.as_str());
        v["job"]["state"] == "done"
    });
    assert!(r.is_ok(), "{r:?}");
    let (st, v) = call("POST", &id.path("/ack"), None);
    assert_eq!(st, StatusCode::OK, "ack did not find the job: {v}");
}
