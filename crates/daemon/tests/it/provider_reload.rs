// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2177: `POST /providers/reload` applies a hand edit of providers.toml with no restart; a
//! bad file is a 400 and changes nothing; a viewer may not call it. No network.

use crate::support::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

const PROVIDERS: &str = "[provider.alpha]\nadapter = \"claude\"\nbilling = \"free\"\n";

fn call(d: &Arc<Daemon>, method: &str, path: &str) -> (u16, Value) {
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
                .body(axum::body::Body::from(json!({}).to_string()))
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

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

#[test]
fn a_hand_edit_shows_after_the_reload_route() {
    let (s, d) = world();
    let before = d.accounts.get()[0].priority;
    std::fs::write(
        s.config_dir.join("providers.toml"),
        format!("{PROVIDERS}priority = 7\n"),
    )
    .unwrap();
    let (code, v) = call(&d, "POST", "/providers/reload");
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["reloaded"], 1);
    assert_ne!(before, d.accounts.get()[0].priority);
    assert_eq!(d.accounts.get()[0].priority, Some(7));
    let (code, v) = call(&d, "GET", "/providers");
    assert_eq!(code, 200);
    assert!(v.to_string().contains("alpha"));
}

#[test]
fn a_bad_file_is_a_400_and_changes_nothing() {
    let (s, d) = world();
    std::fs::write(
        s.config_dir.join("providers.toml"),
        "[provider.alpha]\nadapter = \n",
    )
    .unwrap();
    let (code, v) = call(&d, "POST", "/providers/reload");
    assert_eq!(code, 400, "{v}");
    assert!(!v["error"].to_string().is_empty() || !v.to_string().is_empty());
    assert_eq!(d.accounts.len(), 1);
    assert_eq!(d.accounts.get()[0].name, "alpha");
}

#[test]
fn a_viewer_is_refused_the_reload() {
    use mason_core::access::{decide, Access, Role};
    assert!(matches!(
        decide(Role::Viewer, "POST", "/providers/reload"),
        Access::Refuse(403, _)
    ));
    assert_eq!(
        decide(Role::Owner, "POST", "/providers/reload"),
        Access::Allow
    );
}
