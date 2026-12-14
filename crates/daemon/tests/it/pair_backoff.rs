// SPDX-License-Identifier: GPL-3.0-or-later

//! Wrong pairing codes are counted per source: a host that keeps guessing is held off with a 429
//! and `Retry-After`, and another host still pairs with the owner's code. The banner for a pair
//! request names the address it came from. No sockets: the LAN router is driven directly with a
//! `Source` extension, and nothing waits on a clock.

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

async fn post(d: &Arc<Daemon>, ip: &str, path: &str, body: Value) -> (u16, Option<String>, Value) {
    let app = mason_daemon::lan::router(d.clone()).layer(Extension(Source(ip.into())));
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let retry = resp
        .headers()
        .get("retry-after")
        .map(|v| v.to_str().unwrap().to_string());
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        retry,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guessing_source_is_held_off_and_another_source_still_pairs() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start_with(|c| {
        c.owner_names = vec!["brian".into()];
        c.reload_interval = Duration::from_secs(3600);
    });
    // B asks to pair; the owner allows; B is told to scan.
    let held = {
        let d = d.clone();
        tokio::spawn(
            async move { post(&d, "10.0.0.9", "/pair/request", json!({"name": "Bea"})).await },
        )
    };
    wait_for("a pending pairing request", 20, || {
        d.lan.requests.pending().len() == 1
    });
    // The banner says where the request came from.
    let w = d.world().unwrap();
    let banners: Vec<_> = Ctx::new(&d, &w)
        .header("")
        .banners
        .into_iter()
        .filter(|b| b.kind == "pair_request")
        .collect();
    assert_eq!(banners.len(), 1);
    assert!(banners[0].text.contains("10.0.0.9"), "{}", banners[0].text);
    assert!(
        banners[0].detail.contains("10.0.0.9"),
        "{}",
        banners[0].detail
    );
    let id = d.lan.requests.pending()[0].id;
    let _ = mason_daemon::pair_request::allow(
        axum::extract::State(d.clone()),
        axum::extract::Path(id),
        Some(Json(json!({"role": "viewer"}))),
    )
    .await
    .unwrap();
    let (status, _, got) = held.await.unwrap();
    assert_eq!(status, 200);
    // The answer is a doorbell: no code. The owner's monitor makes the code (`POST /pair/codes`)
    // and B scans it; here the same record is made directly.
    assert!(got["code"].is_null());
    assert_eq!(got["scan"], true);
    let code = "12345678".to_string();
    d.lan.issue(
        code.clone(),
        mason_core::access::Role::Viewer,
        mason_daemon::daemon::now_ms(),
    );

    // A guesses: three misses are 400s, then the source is held off.
    let mut seen = Vec::new();
    for _ in 0..6 {
        let (st, retry, _) = post(&d, "10.0.0.2", "/pair", json!({"code": "00000000"})).await;
        seen.push((st, retry));
    }
    let statuses: Vec<u16> = seen.iter().map(|s| s.0).collect();
    assert_eq!(statuses, [400, 400, 400, 429, 429, 429]);
    assert!(seen[3].1.as_deref().unwrap().parse::<u64>().unwrap() >= 1);

    // A's guesses did not void the code: B pairs with it.
    let (st, _, paired) = post(
        &d,
        "10.0.0.9",
        "/pair",
        json!({"code": code, "name": "Bea"}),
    )
    .await;
    assert_eq!(st, 200);
    assert!(paired["token"].as_str().is_some());
}
