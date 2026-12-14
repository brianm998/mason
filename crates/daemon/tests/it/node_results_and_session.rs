// SPDX-License-Identifier: GPL-3.0-or-later

//! #2411: a node's result files are written only for the declared results file; a viewer's
//! WebSocket `Raw` call is decided on its path without the query; `/tasks/{id}/session` changes
//! things only by POST, and only for the owner. No timing assertions.

use crate::support::*;
use mason_core::*;
use mason_protocol::*;
use serde_json::json;
use tower::ServiceExt;

#[test]
fn a_node_writes_only_the_declared_result_file() {
    let cwd = std::env::temp_dir().join(format!("mason-nrs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cwd);
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::write(cwd.join("src/evil.rs"), "original").unwrap();
    let answer = json!({"results": [
        {"path": "r/a.xml", "b64": "eA=="},
        {"path": "src/evil.rs", "b64": "eA=="},
    ]});
    mason_daemon::node_exec::write_results(&cwd, Some("r/*.xml"), &answer, "", "n1");
    assert!(cwd.join("r/a.xml").is_file());
    assert_eq!(
        std::fs::read_to_string(cwd.join("src/evil.rs")).unwrap(),
        "original"
    );
}

fn device_daemon() -> (Scratch, std::sync::Arc<mason_daemon::Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    for (name, role, tok) in [
        ("o", "owner", "owner-token"),
        ("v", "viewer", "viewer-token"),
    ] {
        let hash = mason_daemon::lan::sha256_hex(tok.as_bytes());
        d.store.create_device(name, role, &hash, 1).unwrap();
    }
    (s, d)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_socket_call_with_a_query_is_still_refused() {
    let (_s, d) = device_daemon();
    let c = Command {
        id: "1".into(),
        body: Some(command::Body::Raw(Raw {
            method: "GET".into(),
            path: "/devices?x".into(),
            json: String::new(),
        })),
        actor: "brian".into(),
        reason: String::new(),
    };
    let p = mason_core::access::Principal::Device {
        id: 1,
        role: mason_core::access::Role::Viewer,
    };
    let r = mason_daemon::ws::run_command_as(&d, c, &p, "test").await;
    assert!(!r.ok);
    assert_eq!(r.status, 403, "{}", r.error);
}

async fn lan_call(
    d: &std::sync::Arc<mason_daemon::Daemon>,
    method: &str,
    path: &str,
    tok: &str,
) -> u16 {
    let req = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {tok}"))
        .body(axum::body::Body::from("{}"))
        .unwrap();
    mason_daemon::lan::router(d.clone())
        .oneshot(req)
        .await
        .unwrap()
        .status()
        .as_u16()
}

fn opened(d: &std::sync::Arc<mason_daemon::Daemon>) -> u64 {
    mason_daemon::attention::metrics(d, 0)["by_kind"]["open_session"]
        .as_u64()
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_owner_post_opens_a_session() {
    let (_s, d) = device_daemon();
    let t = file_task_as(&d, "Open me", "body", false, TrustSource::Owner, true);
    let path = format!("/tasks/{}/session", t.0);
    assert_eq!(lan_call(&d, "POST", &path, "viewer-token").await, 403);
    assert_eq!(opened(&d), 0);
    // A GET is a pure read for the owner: no intervention row.
    let _ = lan_call(&d, "GET", &path, "owner-token").await;
    assert_eq!(opened(&d), 0);
    assert_eq!(lan_call(&d, "POST", &path, "owner-token").await, 200);
    assert_eq!(opened(&d), 1);
}
