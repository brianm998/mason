// SPDX-License-Identifier: GPL-3.0-or-later

//! The owner-only endpoints read who acts from `x-mason-as`: the owner's name gets past the
//! check, and an empty one is refused with a message that names `--as` (s2090).

use crate::support;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

fn post(d: &Arc<Daemon>, who: &str, path: String, body: Value) -> (u16, Value) {
    let d = d.clone();
    let who = who.to_string();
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
                .header("x-mason-as", who)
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

#[test]
fn diagnose_needs_the_owners_identity_and_the_refusal_says_how() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    let owner = d.cfg.owner_names[0].clone();
    // No such task: the owner gets past the identity check to the 404.
    let (code, _) = post(&d, &owner, "/tasks/987654/diagnose".into(), json!({}));
    assert_eq!(code, 404);
    let (code, body) = post(&d, "", "/tasks/987654/diagnose".into(), json!({}));
    assert_eq!(code, 403);
    let text = body.to_string();
    assert!(text.contains("no identity was sent"), "{text}");
    assert!(text.contains("--as"), "{text}");
    let (code, body) = post(&d, "stranger", "/tasks/987654/diagnose".into(), json!({}));
    assert_eq!(code, 403);
    assert!(body.to_string().contains("not the owner's identity"));
}
