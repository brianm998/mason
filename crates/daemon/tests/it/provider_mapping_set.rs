// SPDX-License-Identifier: GPL-3.0-or-later

//! #3310: `POST /providers/mapping/{adapter}` sets one cell of the provider file, refuses a file
//! that would have problems, removes the cell for "built-in", and drops an effort the new model
//! does not take. No network.

use crate::support::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn call(d: &Arc<Daemon>, path: &str, body: Value) -> (u16, Value) {
    let d = d.clone();
    let path = path.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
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

fn world() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let d = s.start();
    (s, d)
}

fn file(s: &Scratch) -> std::path::PathBuf {
    s.config_dir.join("providers/claude.toml")
}

fn cell<'a>(v: &'a Value, tier: &str, level: &str) -> &'a Value {
    v["view"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["tier"] == tier && r["level"].as_str().unwrap_or("") == level)
        .unwrap_or_else(|| panic!("no row {tier} {level}"))
}

#[test]
fn set_tier_model_writes_provider_file_and_view_shows_it() {
    let (s, d) = world();
    let (code, v) = call(
        &d,
        "/providers/mapping/claude",
        json!({"tier": "deep", "level": "medium", "model": "opus"}),
    );
    assert_eq!(code, 200, "{v}");
    let text = std::fs::read_to_string(file(&s)).unwrap();
    assert!(text.contains("[deep]") && text.contains("opus"), "{text}");
    let r = cell(&v, "deep", "medium");
    assert_eq!(r["model"], "opus");
    assert_eq!(r["source"], "provider file");
    // The view of the account says the same, and the diagnose row is settable too.
    let v2 = mason_daemon::tiermap::provider_view(&d, "claude").unwrap();
    let row = v2
        .rows
        .iter()
        .find(|r| r.tier == "deep" && r.level == "medium")
        .unwrap();
    assert_eq!(row.model, "opus");
    let (code, v) = call(
        &d,
        "/providers/mapping/claude",
        json!({"tier": "diagnose", "model": "sonnet"}),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(cell(&v, "diagnose", "")["model"], "sonnet");
}

#[test]
fn set_tier_model_refuses_bad_effort_and_leaves_file_unchanged() {
    let (s, d) = world();
    std::fs::create_dir_all(s.config_dir.join("providers")).unwrap();
    let bad = "[deep]\nhigh = { model = \"opus\", effort = \"ultra\" }\n";
    std::fs::write(file(&s), bad).unwrap();
    let (code, v) = call(
        &d,
        "/providers/mapping/claude",
        json!({"tier": "light", "level": "low", "model": "haiku"}),
    );
    assert_eq!(code, 400, "{v}");
    assert!(v.to_string().contains("ultra"), "{v}");
    assert_eq!(std::fs::read_to_string(file(&s)).unwrap(), bad);
    // A cell that is not one is refused as well.
    let (code, _) = call(
        &d,
        "/providers/mapping/claude",
        json!({"tier": "huge", "level": "low", "model": "x"}),
    );
    assert_eq!(code, 400);
    let (code, _) = call(
        &d,
        "/providers/mapping/nope",
        json!({"tier": "deep", "level": "low", "model": "x"}),
    );
    assert_eq!(code, 404);
}

#[test]
fn set_tier_model_builtin_removes_the_cell() {
    let (s, d) = world();
    std::fs::create_dir_all(s.config_dir.join("providers")).unwrap();
    std::fs::write(
        file(&s),
        "[deep]\nlow = { model = \"opus\" }\n[light]\nhigh = { model = \"sonnet\" } # mine\n",
    )
    .unwrap();
    let (code, v) = call(
        &d,
        "/providers/mapping/claude",
        json!({"tier": "deep", "level": "low", "model": ""}),
    );
    assert_eq!(code, 200, "{v}");
    let text = std::fs::read_to_string(file(&s)).unwrap();
    assert!(!text.contains("[deep]") && !text.contains("opus"), "{text}");
    assert!(text.contains("# mine") && text.contains("sonnet"), "{text}");
    assert_eq!(cell(&v, "deep", "low")["source"], "built-in");
}

#[test]
fn set_tier_model_drops_effort_the_new_model_does_not_take() {
    let (s, d) = world();
    std::fs::create_dir_all(s.config_dir.join("providers")).unwrap();
    std::fs::write(
        file(&s),
        "[deep]\nlow = { model = \"opus\", effort = \"high\" }\n",
    )
    .unwrap();
    let cat = |slug: &str, efforts: &[&str]| mason_adapter_api::ModelInfo {
        slug: slug.into(),
        display_name: slug.into(),
        offered: true,
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        default_effort: None,
        description: String::new(),
        context_window: None,
    };
    let catalogue = [cat("plain", &["low"]), cat("big", &["low", "high"])];
    let body = json!({"tier": "deep", "level": "low", "model": "plain"});
    let r =
        mason_daemon::provider_api::set_tier_model_with(&d, "brian", "claude", &body, &catalogue)
            .unwrap();
    assert!(r["note"].as_str().unwrap().contains("high"), "{r}");
    let text = std::fs::read_to_string(file(&s)).unwrap();
    assert!(text.contains("plain") && !text.contains("effort"), "{text}");
    // A model that takes the effort keeps it.
    std::fs::write(
        file(&s),
        "[deep]\nlow = { model = \"opus\", effort = \"high\" }\n",
    )
    .unwrap();
    let body = json!({"tier": "deep", "level": "low", "model": "big"});
    let r =
        mason_daemon::provider_api::set_tier_model_with(&d, "brian", "claude", &body, &catalogue)
            .unwrap();
    assert_eq!(r["note"], "");
    assert!(std::fs::read_to_string(file(&s))
        .unwrap()
        .contains("effort = \"high\""));
}
