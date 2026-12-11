// SPDX-License-Identifier: GPL-3.0-or-later

//! Phone-initiated pairing: a request over the LAN router is held, the owner allows it over the
//! main API, the held connection returns an ordinary code, the code pairs once and the token
//! works. A second source never sees the first one's code; deny and a viewer's try give none.

use crate::support::*;
use axum::body::Body;
use axum::http::Request;
use axum::{Extension, Json};
use mason_daemon::pair_request::Source;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

type Held = tokio::task::JoinHandle<(u16, Value)>;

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

fn ask(d: &Arc<Daemon>, ip: &'static str, name: &'static str) -> Held {
    let d = d.clone();
    tokio::spawn(async move { send(&d, ip, "/pair/request", "", json!({"name": name})).await })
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

async fn allow(d: &Arc<Daemon>, id: u64, role: &str) -> u16 {
    match mason_daemon::pair_request::allow(
        axum::extract::State(d.clone()),
        axum::extract::Path(id),
        Some(Json(json!({"role": role}))),
    )
    .await
    {
        Ok(_) => 200,
        Err((s, _)) => s.as_u16(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn allow_returns_one_code_to_the_asking_connection_only() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = start(&s);
    let first = ask(&d, "10.0.0.2", "Ann's phone");
    waiting(&d, 1);
    let second = ask(&d, "10.0.0.3", "Other");
    waiting(&d, 2);
    // The monitors see one banner for each, with the id in the target.
    let ids: Vec<u64> = d.lan.requests.pending().iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), 2);
    let w = d.world().unwrap();
    let v = Ctx::new(&d, &w);
    let banners: Vec<_> = v
        .header("")
        .banners
        .into_iter()
        .filter(|b| b.kind == "pair_request")
        .collect();
    assert_eq!(banners.len(), 2);
    assert!(banners[0].text.contains("Ann's phone"));
    assert_eq!(banners[0].level, "action");
    assert_eq!(
        banners[0].target,
        format!("mason://pair-request/{}", ids[0])
    );

    assert_eq!(allow(&d, ids[0], "owner").await, 200);
    let (status, got) = first.await.unwrap();
    assert_eq!(status, 200);
    let code = got["code"].as_str().unwrap().to_string();
    assert_eq!(got["role"], "owner");
    assert_eq!(code.len(), 8);
    // Deciding it twice finds nothing.
    assert_eq!(allow(&d, ids[0], "owner").await, 404);

    // The second source is still waiting, and denying it gives no code.
    waiting(&d, 1);
    assert!(!second.is_finished());
    let deny = mason_daemon::pair_request::deny(
        axum::extract::State(d.clone()),
        axum::extract::Path(ids[1]),
    )
    .await;
    assert!(deny.is_ok());
    let (status, got) = second.await.unwrap();
    assert_eq!(status, 403);
    assert!(got["code"].is_null());
    waiting(&d, 0);

    // The code pairs once, and the token works on the guarded routes.
    let (status, paired) = send(
        &d,
        "10.0.0.2",
        "/pair",
        "",
        json!({"code": code, "name": "Ann"}),
    )
    .await;
    assert_eq!(status, 200);
    let token = paired["token"].as_str().unwrap();
    let again = send(&d, "10.0.0.2", "/pair", "", json!({"code": code})).await;
    assert_eq!(again.0, 400);
    let app = mason_daemon::lan::router(d.clone());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/status")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_pending_request_per_source_and_five_overall() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = start(&s);
    let _a = ask(&d, "10.0.0.2", "a");
    waiting(&d, 1);
    let (status, _) = send(&d, "10.0.0.2", "/pair/request", "", json!({"name": "b"})).await;
    assert_eq!(status, 429);
    let _held: Vec<Held> = ["10.0.1.1", "10.0.1.2", "10.0.1.3", "10.0.1.4"]
        .into_iter()
        .enumerate()
        .map(|(i, ip)| {
            let h = ask(&d, ip, "x");
            waiting(&d, i + 2);
            h
        })
        .collect();
    let (status, _) = send(&d, "10.0.2.1", "/pair/request", "", json!({"name": "six"})).await;
    assert_eq!(status, 429);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_token_cannot_allow_and_the_route_needs_a_token() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = start(&s);
    let h = ask(&d, "10.0.0.2", "phone");
    waiting(&d, 1);
    let id = d.lan.requests.pending()[0].id;
    let hash = mason_daemon::lan::sha256_hex(b"viewer-token");
    d.store.create_device("v", "viewer", &hash, 1).unwrap();
    let path = format!("/pair/requests/{id}/allow");
    let (status, _) = send(
        &d,
        "10.0.0.9",
        &path,
        "viewer-token",
        json!({"role": "owner"}),
    )
    .await;
    assert_eq!(status, 403);
    let (status, _) = send(&d, "10.0.0.9", &path, "", json!({"role": "owner"})).await;
    assert_eq!(status, 401);
    // Still waiting, and nothing was issued.
    assert_eq!(d.lan.requests.pending().len(), 1);
    assert!(!h.is_finished());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_hangs_up_leaves_nothing_behind() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = start(&s);
    let h = ask(&d, "10.0.0.2", "phone");
    waiting(&d, 1);
    h.abort();
    waiting(&d, 0);
}
