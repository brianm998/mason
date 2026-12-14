// SPDX-License-Identifier: GPL-3.0-or-later

//! Lease ids carry a boot epoch (decision 2570): a `mason run` that outlives a daemon restart
//! can neither release nor block a lease of the new daemon, whatever its counter says.

use crate::support;
use mason_daemon::sched::LeaseState;
use mason_resources::{Locks, Take};
use serde_json::{json, Value};
use support::*;

fn call(
    d: &std::sync::Arc<mason_daemon::Daemon>,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let d = d.clone();
    let (method, path) = (method.to_string(), path.to_string());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method(method.as_str())
                .uri(path)
                .header("content-type", "application/json")
                .header("x-mason-as", "owner")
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

/// Take the kernel locks the way the CLI does once the lease is granted. `marker_only`: the
/// old client holds just its marker (the slots it holds are the kernel-take path's business).
fn take_locks(
    d: &std::sync::Arc<mason_daemon::Daemon>,
    id: u64,
    marker_only: bool,
) -> mason_resources::Held {
    let LeaseState::Granted {
        classes,
        exclusive,
        capacity,
        locks_dir,
    } = d.broker.lease_poll(id)
    else {
        panic!("lease {id} was not granted: {}", d.broker.snapshot());
    };
    let (classes, exclusive) = if marker_only {
        (Default::default(), false)
    } else {
        (classes, exclusive)
    };
    Locks::new(locks_dir)
        .unwrap()
        .take(id, "client", 1, &Take { classes, exclusive }, &capacity)
        .expect("the marker is free")
}

#[test]
fn an_old_clients_release_does_not_touch_the_new_daemons_lease() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    let (code, v) = call(
        &d,
        "POST",
        "/leases",
        json!({"uses": {"compile": 1}, "label": "old"}),
    );
    assert_eq!(code, 200, "{v}");
    let old = v["id"].as_u64().unwrap();
    // The old client keeps its locks across the restart.
    let old_held = take_locks(&d, old, true);
    drop(d);

    let d = s.start();
    let (code, v) = call(
        &d,
        "POST",
        "/leases",
        json!({"uses": {"compile": 1}, "label": "new"}),
    );
    assert_eq!(code, 200, "{v}");
    let new = v["id"].as_u64().unwrap();
    assert_ne!(new, old);
    assert_ne!(new >> 32, old >> 32, "a different boot epoch");
    // Its marker locks although the old client still holds its own.
    let new_held = take_locks(&d, new, false);

    let (code, v) = call(&d, "POST", &format!("/leases/{old}/release"), json!({}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["released"], false);
    assert_eq!(v["stale_epoch"], true);
    let (_, v) = call(&d, "GET", &format!("/leases/{old}"), json!({}));
    assert_eq!(v["state"], "gone");
    assert!(
        matches!(d.broker.lease_poll(new), LeaseState::Granted { .. }),
        "the new lease is still held"
    );

    drop(old_held);
    drop(new_held);
    let (code, v) = call(&d, "POST", &format!("/leases/{new}/release"), json!({}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["released"], true);
    assert!(
        matches!(d.broker.lease_poll(new), LeaseState::Gone),
        "nothing is left over"
    );
}
