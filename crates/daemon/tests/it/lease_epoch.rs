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

#[test]
fn a_request_made_again_after_a_restart_keeps_its_place() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    // A class nobody declared has one slot and no CPU or heat gate.
    let ask = |d: &std::sync::Arc<mason_daemon::Daemon>, label: &str, resume: Value| {
        let (code, v) = call(
            d,
            "POST",
            "/leases",
            json!({"uses": {"widget": 1}, "label": label, "resume": resume}),
        );
        assert_eq!(code, 200, "{v}");
        v
    };
    ask(&d, "holds", Value::Null);
    let waiting = ask(&d, "waits", Value::Null);
    assert_eq!(waiting["resumed"], false);
    let old = waiting["id"].as_u64().unwrap();
    let since = waiting["since_ms"].as_u64().unwrap();
    drop(d);

    let d = s.start();
    let holds = ask(&d, "holds again", Value::Null)["id"].as_u64().unwrap();
    let newer = ask(&d, "newer", Value::Null);
    let newer_id = newer["id"].as_u64().unwrap();
    // No claim without an id of an earlier boot, and none of a time after this boot.
    let hour = 60 * 60 * 1000;
    let mut refused = vec![];
    for resume in [
        json!({"lease": holds, "since_ms": since}),
        json!({"since_ms": since}),
        json!({"lease": old, "since_ms": since + hour}),
        json!({"lease": old, "since_ms": since - 25 * hour}),
    ] {
        let v = ask(&d, "claims", resume.clone());
        assert_eq!(v["resumed"], false, "{resume}");
        refused.push(v["id"].as_u64().unwrap());
    }
    let again = ask(&d, "waits", json!({"lease": old, "since_ms": since}));
    assert_eq!(again["resumed"], true, "{again}");
    assert_eq!(again["since_ms"], since);
    let again = again["id"].as_u64().unwrap();

    assert!(d.broker.lease_close(holds));
    assert!(
        matches!(d.broker.lease_poll(again), LeaseState::Granted { .. }),
        "it goes ahead of what arrived after it: {}",
        d.broker.snapshot()
    );
    for id in refused.into_iter().chain([newer_id]) {
        assert!(matches!(
            d.broker.lease_poll(id),
            LeaseState::Waiting { .. }
        ));
    }
}

#[test]
fn a_repeated_request_after_a_restart_leaves_one_lease() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    // Two processes that are alive.
    let (me, other) = (std::process::id(), mason_platform::process::parent_pid());
    let ask =
        |d: &std::sync::Arc<mason_daemon::Daemon>, pid: u32, pipeline: Value, resume: Value| {
            let (code, v) = call(
                d,
                "POST",
                "/leases",
                json!({"uses": {"widget": 1}, "label": "x", "pid": pid,
                   "pipeline": pipeline, "resume": resume}),
            );
            assert_eq!(code, 200, "{v}");
            (v["id"].as_u64().unwrap(), v)
        };
    for pipeline in [Value::Null, json!("starpipe")] {
        let d = s.start();
        let (old, first) = ask(&d, me, pipeline.clone(), Value::Null);
        let since = first["since_ms"].as_u64().unwrap();
        drop(d);

        let d = s.start();
        let gone = |id| matches!(d.broker.lease_poll(id), LeaseState::Gone);
        let waits = |id| matches!(d.broker.lease_poll(id), LeaseState::Waiting { .. });
        let (holder, _) = ask(&d, me, Value::Null, Value::Null);
        let resume = json!({"lease": old, "since_ms": since});
        let (lost, _) = ask(&d, me, pipeline.clone(), resume.clone());
        let (theirs, _) = ask(&d, other, pipeline.clone(), resume.clone());
        assert!(waits(lost), "another process's request closes nothing");
        let (again, v) = ask(&d, me, pipeline.clone(), resume.clone());
        assert_eq!(v["resumed"], true, "{v}");
        assert!(
            gone(lost),
            "the first copy is closed: {}",
            d.broker.snapshot()
        );
        assert!(waits(again) && waits(theirs));
        // A time out of bound keeps no place, but is still the same request.
        let late = json!({"lease": old, "since_ms": since + 60 * 60 * 1000});
        let (last, v) = ask(&d, me, pipeline.clone(), late);
        assert_eq!(v["resumed"], false, "{v}");
        assert!(gone(again));
        // An id of this boot names no earlier request.
        let now = json!({"lease": holder, "since_ms": since});
        let (a, _) = ask(&d, me, pipeline.clone(), now.clone());
        let (b, _) = ask(&d, me, pipeline.clone(), now);
        assert!(waits(a) && waits(b));
        for id in [theirs, a, b] {
            assert!(d.broker.lease_close(id));
        }
        let (kept, _) = ask(&d, me, pipeline.clone(), resume);
        assert!(gone(last));
        assert!(d.broker.lease_close(holder));
        assert!(
            matches!(d.broker.lease_poll(kept), LeaseState::Granted { .. }),
            "{}",
            d.broker.snapshot()
        );
        assert!(d.broker.lease_close(kept));
    }
}
