// SPDX-License-Identifier: GPL-3.0-or-later

//! The read-only `/releases` routes (#1684): list with filters, the newest build, one by id,
//! and 404 for an unknown project, train or id.

use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn get(d: &Arc<Daemon>, path: &str) -> (u16, Value) {
    let d = d.clone();
    let path = path.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("GET")
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

fn created(pid: ProjectId, train: &str, build: u64) -> EventKind {
    EventKind::ReleaseBuildCreated {
        project: pid,
        train: train.into(),
        build,
        version: "1.2.0".into(),
        tag: format!("v1.2.0-{build}"),
        base_sha: "abc".into(),
        trigger: "owner".into(),
        previous_build: None,
        last_public: None,
        landed: 1,
        incoming: 0,
        log_path: "/tmp/x.log".into(),
    }
}

#[test]
fn the_release_routes_return_records_and_404() {
    let s = Scratch::new("true", json!({"steps": {}}));
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    d.emit(created(pid, "app", 1)).unwrap();
    d.emit(created(pid, "app", 2)).unwrap();
    d.emit(created(pid, "web", 3)).unwrap();
    d.emit(EventKind::ReleaseStepStarted {
        project: pid,
        train: "app".into(),
        build: 2,
        step: "gate".into(),
    })
    .unwrap();
    d.emit(EventKind::ReleaseVisibilityChanged {
        project: pid,
        train: "app".into(),
        build: 1,
        visibility: ReleaseVisibility::Public,
        observed: "published on GitHub".into(),
    })
    .unwrap();

    let (code, v) = get(&d, "/releases");
    assert_eq!(code, 200);
    assert_eq!(v["releases"].as_array().unwrap().len(), 3);
    let (code, v) = get(&d, "/releases?project=scratch&train=app");
    assert_eq!(code, 200);
    let rows = v["releases"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["visibility"], "public");
    assert_eq!(rows[0]["observed"], "published on GitHub");
    assert_eq!(rows[1]["steps"][0]["name"], "gate");
    assert_eq!(rows[1]["steps"][0]["state"], "started");
    assert_eq!(rows[1]["project"], "scratch");

    let (code, v) = get(&d, "/releases/last?project=scratch&train=app");
    assert_eq!((code, v["build"].as_u64()), (200, Some(2)));
    let (code, v) = get(&d, "/releases/last?project=scratch&train=web");
    assert_eq!((code, v["build"].as_u64()), (200, Some(3)));
    let (code, v) = get(&d, "/releases/1");
    assert_eq!((code, v["tag"].as_str()), (200, Some("v1.2.0-1")));

    for path in [
        "/releases?project=nope",
        "/releases?project=scratch&train=nope",
        "/releases/last?project=nope",
        "/releases/last?project=scratch&train=nope",
        "/releases/99",
    ] {
        assert_eq!(get(&d, path).0, 404, "{path}");
    }
    assert_eq!(get(&d, "/releases/last").0, 400);
}
