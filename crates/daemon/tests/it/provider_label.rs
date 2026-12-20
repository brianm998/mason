// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3311: renaming an LLM account's label over the API shows in the providers list, keeps
//! the account's key name, and clears again.

use crate::support::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

const PROVIDERS: &str = "[provider.alpha]\nadapter = \"claude\"\nbilling = \"free\"\n";

fn call(d: &Arc<Daemon>, path: &str, body: Value) -> (u16, Value) {
    let d = d.clone();
    let path = path.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let method = if body.is_null() { "GET" } else { "POST" };
            let req = axum::http::Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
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

fn shown(d: &Arc<Daemon>) -> (String, String) {
    let (code, v) = call(d, "/providers", Value::Null);
    assert_eq!(code, 200, "{v}");
    let r = &v["providers"].as_array().unwrap()[0];
    (
        r["name"].as_str().unwrap().to_string(),
        r["label"].as_str().unwrap_or_default().to_string(),
    )
}

#[test]
fn provider_label_shows_in_providers_list_then_clears() {
    let s = Scratch::new("test -f hello.txt", happy_script());
    std::fs::write(s.config_dir.join("providers.toml"), PROVIDERS).unwrap();
    s.write_project("scratch", "test -f hello.txt", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);

    let (code, v) = call(&d, "/providers/alpha/label", json!({"label": "Work Max"}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(shown(&d), ("alpha".into(), "Work Max".into()));
    let text = std::fs::read_to_string(s.config_dir.join("providers.toml")).unwrap();
    assert!(text.contains("label = \"Work Max\""), "{text}");

    // A bad label and an unknown account change nothing.
    let (code, _) = call(&d, "/providers/alpha/label", json!({"label": "a\nb"}));
    assert_eq!(code, 400);
    let (code, _) = call(&d, "/providers/nope/label", json!({"label": "x"}));
    assert_eq!(code, 400);
    assert_eq!(shown(&d).1, "Work Max");

    let (code, v) = call(&d, "/providers/alpha/label", json!({"label": ""}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(shown(&d), ("alpha".into(), "alpha".into()));
}
