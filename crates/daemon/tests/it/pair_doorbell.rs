// SPDX-License-Identifier: GPL-3.0-or-later

//! The pairing request is a doorbell (#2737): Allow answers the held request with "scan", never
//! a code, and issues none; a denied source and a muted daemon are refused at once with 429; the
//! owner-only routes stay closed to a viewer token and to a caller with no token.

use crate::support::*;
use axum::body::Body;
use axum::http::Request;
use axum::{Extension, Json};
use mason_daemon::pair_request::Source;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

async fn send(d: &Arc<Daemon>, ip: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
    let app = mason_daemon::lan::router(d.clone()).layer(Extension(Source(ip.into())));
    let mut req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    if !token.is_empty() {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let resp = app
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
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
}

type Held = tokio::task::JoinHandle<(u16, Value)>;

fn ask(d: &Arc<Daemon>, ip: &'static str) -> Held {
    let d = d.clone();
    tokio::spawn(async move { send(&d, ip, "/pair/request", "", json!({"name": "phone"})).await })
}

fn waiting(d: &Arc<Daemon>, n: usize) {
    wait_for("pending pairing requests", 20, || {
        d.lan.requests.pending().len() == n
    });
}

fn start(s: &Scratch) -> Arc<Daemon> {
    s.start_with(|c| {
        c.owner_names = vec!["brian".into()];
        c.reload_interval = Duration::from_secs(3600);
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn allow_answers_scan_with_no_code_and_issues_none() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = start(&s);
    let h = ask(&d, "10.0.0.2");
    waiting(&d, 1);
    let id = d.lan.requests.pending()[0].id;
    let before = d.lan.codes_waiting();
    let r = mason_daemon::pair_request::allow(
        axum::extract::State(d.clone()),
        axum::extract::Path(id),
        Some(Json(json!({"role": "viewer"}))),
    )
    .await
    .unwrap();
    assert_eq!(r.0["allowed"], id);
    let (status, body) = h.await.unwrap();
    assert_eq!(status, 200);
    assert_eq!(body["allowed"], true);
    assert_eq!(body["scan"], true);
    assert_eq!(body["role"], "viewer");
    assert!(!body.to_string().contains("code"));
    assert_eq!(d.lan.codes_waiting(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_source_is_refused_at_once_and_mute_refuses_everyone() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = start(&s);
    let h = ask(&d, "10.0.0.2");
    waiting(&d, 1);
    let id = d.lan.requests.pending()[0].id;
    let _ =
        mason_daemon::pair_request::deny(axum::extract::State(d.clone()), axum::extract::Path(id))
            .await
            .unwrap();
    assert_eq!(h.await.unwrap().0, 403);
    let (status, body) = send(&d, "10.0.0.2", "/pair/request", "", json!({"name": "x"})).await;
    assert_eq!(status, 429);
    assert!(body["error"].as_str().unwrap().contains("declined"));

    let _ = mason_daemon::pair_request::mute(
        axum::extract::State(d.clone()),
        Json(json!({"minutes": 60})),
    )
    .await
    .unwrap();
    let (status, body) = send(&d, "10.0.0.7", "/pair/request", "", json!({"name": "y"})).await;
    assert_eq!(status, 429);
    assert!(body["error"].as_str().unwrap().contains("paused"));
    assert!(d.lan.requests.pending().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_and_a_caller_with_no_token_cannot_mute_or_allow() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = start(&s);
    let h = ask(&d, "10.0.0.2");
    waiting(&d, 1);
    let id = d.lan.requests.pending()[0].id;
    let hash = mason_daemon::lan::sha256_hex(b"viewer-token");
    d.store.create_device("v", "viewer", &hash, 1).unwrap();
    for path in [
        "/pair/requests/mute".to_string(),
        format!("/pair/requests/{id}/allow"),
    ] {
        let (status, _) = send(&d, "10.0.0.9", &path, "viewer-token", json!({"minutes": 5})).await;
        assert_eq!(status, 403, "{path}");
        let (status, _) = send(&d, "10.0.0.9", &path, "", json!({"minutes": 5})).await;
        assert_eq!(status, 401, "{path}");
    }
    assert_eq!(d.lan.requests.pending().len(), 1);
    assert!(!h.is_finished());
    // Not muted: a new source can still ask.
    let _h2 = ask(&d, "10.0.0.3");
    waiting(&d, 2);
}
