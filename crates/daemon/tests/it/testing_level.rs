// SPDX-License-Identifier: GPL-3.0-or-later

//! #3302: a filed task says how much testing it needs (`none|smoke|medium|full`, plus an exact
//! `override`). It is stored as task overrides, reported by `/tasks/{id}`, and the owner can
//! change it before the test step.

use crate::support::*;
use mason_core::testing_level::{KEY_LEVEL, KEY_OVERRIDE};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;

fn call(d: &Arc<Daemon>, method: &str, who: &str, path: String, body: Value) -> (u16, Value) {
    let d = d.clone();
    let (method, who) = (method.to_string(), who.to_string());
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
                .header("x-mason-as", who)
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

fn started() -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    (s, d)
}

fn add(d: &Arc<Daemon>, extra: Value) -> (u16, Value) {
    let mut b = json!({"project": "scratch", "title": "T", "body": "x", "proposed": true});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    call(d, "POST", "", "/tasks".into(), b)
}

#[test]
fn task_add_records_level_and_override() {
    let (_s, d) = started();
    let (c, a) = add(&d, json!({"testing": "smoke"}));
    assert_eq!(c, 200, "{a}");
    let t = a["task"].as_u64().unwrap();
    let ov = d.store.task_overrides(t).unwrap();
    assert!(ov.contains(&(KEY_LEVEL.into(), "smoke".into())), "{ov:?}");
    assert!(!ov.iter().any(|(k, _)| k == KEY_OVERRIDE), "{ov:?}");

    let (c, a) = add(
        &d,
        json!({"title": "U", "testing": "full", "testing_override": true}),
    );
    assert_eq!(c, 200, "{a}");
    let ov = d.store.task_overrides(a["task"].as_u64().unwrap()).unwrap();
    assert!(ov.contains(&(KEY_LEVEL.into(), "full".into())), "{ov:?}");
    assert!(ov.contains(&(KEY_OVERRIDE.into(), "true".into())), "{ov:?}");

    // Front matter names the level too.
    let (c, a) = add(
        &d,
        json!({"title": "V", "body": "---\ntesting: none\n---\nx"}),
    );
    assert_eq!(c, 200, "{a}");
    let ov = d.store.task_overrides(a["task"].as_u64().unwrap()).unwrap();
    assert!(ov.contains(&(KEY_LEVEL.into(), "none".into())), "{ov:?}");

    // An unknown word is refused with the list; an override needs a level.
    let (c, e) = add(&d, json!({"title": "W", "testing": "heavy"}));
    assert_eq!(c, 400, "{e}");
    assert!(e.to_string().contains("none, smoke, medium, full"), "{e}");
    let (c, _) = add(&d, json!({"title": "X", "testing_override": true}));
    assert_eq!(c, 400);
}

#[test]
fn task_show_and_tasks_api_report_the_level() {
    let (_s, d) = started();
    let (_, a) = add(&d, json!({"testing": "smoke"}));
    let (_, b) = add(
        &d,
        json!({"title": "U", "testing": "full", "testing_override": true}),
    );
    let (_, c) = add(&d, json!({"title": "V"}));
    let show = |v: &Value| call(&d, "GET", "", format!("/tasks/{}", v["task"]), json!(null)).1;
    assert_eq!(show(&a)["testing"]["line"], "smoke (filed)");
    assert_eq!(show(&b)["testing"]["line"], "full (override)");
    let v = show(&c);
    assert_eq!(v["testing"]["line"], "medium (default)", "{v}");
    assert_eq!(v["testing"]["level"], "medium");
    assert_eq!(v["testing"]["override"], false);
}

#[test]
fn owner_can_change_the_level_before_testing() {
    let (_s, d) = started();
    let (_, a) = add(&d, json!({"testing": "smoke"}));
    let id = a["task"].as_u64().unwrap();
    let owner = d.cfg.owner_names[0].clone();
    let path = format!("/tasks/{id}/testing");
    for who in ["", "someone-else"] {
        let (c, _) = call(&d, "POST", who, path.clone(), json!({"level": "full"}));
        assert_eq!(c, 403, "{who:?}");
    }
    let (c, v) = call(&d, "POST", &owner, path.clone(), json!({"level": "bogus"}));
    assert_eq!(c, 400, "{v}");
    let (c, v) = call(
        &d,
        "POST",
        &owner,
        path.clone(),
        json!({"level": "full", "override": true}),
    );
    assert_eq!(c, 200, "{v}");
    assert_eq!(v["testing"]["line"], "full (override)", "{v}");
    let (c, v) = call(&d, "POST", &owner, path, json!({"level": "none"}));
    assert_eq!(c, 200, "{v}");
    assert_eq!(v["testing"]["line"], "none (filed)", "{v}");
    let ov = d.store.task_overrides(id).unwrap();
    assert!(!ov.iter().any(|(k, _)| k == KEY_OVERRIDE), "{ov:?}");
}
