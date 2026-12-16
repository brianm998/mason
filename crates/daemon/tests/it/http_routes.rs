// SPDX-License-Identifier: GPL-3.0-or-later

use crate::support::Scratch;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use mason_core::access::ROUTES;
use mason_daemon::http::{api_router, router};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use tower::ServiceExt;

#[test]
fn every_resource_is_wired_into_the_api() {
    let scratch = Scratch::new("true", json!({"steps": {}}));
    scratch.write_project("scratch", "true", "");
    let daemon = scratch.start_with(|c| c.owner_names = vec!["brian".into()]);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let api = api_router(daemon.clone());
        for path in [
            "/pauses",
            "/intake",
            "/landing",
            "/newproject/choices",
            "/nodes",
            "/alerts",
            "/review",
            "/lan",
            "/projects/scratch/config",
            "/proposals",
            "/providers",
            "/releases",
            "/resources",
            "/sessions",
            "/status",
            "/tasks",
            "/update",
        ] {
            let request = Request::get(path)
                .header("x-mason-as", "brian")
                .body(Body::empty())
                .unwrap();
            let response = api.clone().oneshot(request).await.unwrap();
            assert!(
                response.status().is_success(),
                "GET {path}: {}",
                response.status()
            );
        }

        // OPTIONS lets Axum report the methods it actually attached, without running a handler.
        // The core source parity test also detects any path that is absent from the table.
        let app = router(daemon);
        let mut methods_by_path = BTreeMap::<_, BTreeSet<_>>::new();
        for &(method, path, _) in ROUTES {
            methods_by_path.entry(path).or_default().insert(method);
        }
        for (pattern, mut expected) in methods_by_path {
            let path = pattern
                .split('/')
                .map(|segment| {
                    if segment.starts_with('{') {
                        "__route_test"
                    } else {
                        segment
                    }
                })
                .collect::<Vec<_>>()
                .join("/");
            // Axum attaches HEAD implicitly to each GET.
            if expected.contains("GET") {
                expected.insert("HEAD");
            }
            let request = Request::builder()
                .method(Method::OPTIONS)
                .uri(path)
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "OPTIONS {pattern}"
            );
            let actual = response.headers()[header::ALLOW]
                .to_str()
                .unwrap()
                .split(',')
                .map(str::trim)
                .collect::<BTreeSet<_>>();
            assert_eq!(actual, expected, "{pattern}");
        }
    });
}
