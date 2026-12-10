// SPDX-License-Identifier: GPL-3.0-or-later

//! The help chat of an owner-action task (task 2250): one per task, its first prompt holds the
//! task, every item with its status and the item the owner is stuck on; its agent advises only
//! and its one tool, `revise_item`, changes the instructions the task view shows. A code task
//! has no such chat.

use crate::support::*;
use mason_core::*;
use mason_daemon::{owneraction, owneraction_help as help, usersession};
use serde_json::{json, Value};
use std::sync::Arc;

fn world(out: &std::path::Path) -> (Scratch, Arc<mason_daemon::Daemon>) {
    let record = format!(
        "printf '%s' \"$MASON_STEP_KIND\" > '{0}/kind.txt'; pwd -P > '{0}/pwd.txt'; \
         printf '%s' \"$FAKE_PROMPT\" > '{0}/prompt.txt'",
        out.display()
    );
    let turn = json!([
        {"sh": record},
        {"call": {"tool": "revise_item", "args": {"name": "APPLE_P12",
            "how": "Export it from My Certificates as a .p12 file", "verify": "the release workflow imports it"}}},
        {"say": "Export it from My Certificates; I corrected the item."}
    ]);
    let s = Scratch::new("true", json!({"steps": {"owner_action_help": [turn]}}));
    s.write_project("scratch", "true", "");
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

fn file(d: &Arc<mason_daemon::Daemon>) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let list = owneraction::parse_checklist(&json!([
        {"name": "APPLE_P12", "scope": "env:release", "how": "Export the certificate", "encode": "base64"},
        {"name": "ASC_KEY_ID", "scope": "var", "how": "Copy the key id from App Store Connect"}
    ]))
    .unwrap();
    owneraction::file(
        d,
        pid,
        "Release secrets for the train",
        "These secrets let the release workflow sign; only the owner holds them.",
        list,
        vec![],
    )
    .unwrap()
}

fn post(d: &Arc<mason_daemon::Daemon>, path: &str, body: Value) -> (u16, Value) {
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
                .header("x-mason-as", "brian")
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

fn item_how(d: &Arc<mason_daemon::Daemon>, t: TaskId, name: &str) -> (String, String, String) {
    let w = d.world().unwrap();
    let v = owneraction::view(d, &w, t, &w.owner_actions[&t]);
    let i = v
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .unwrap()
        .clone();
    let s = |k: &str| i[k].as_str().unwrap_or("").to_string();
    (s("how"), s("encode"), s("verify"))
}

#[test]
fn help_opens_once_per_task_knows_the_items_advises_only_and_revises_an_item() {
    let out = tempfile::tempdir().unwrap();
    let (_s, d) = world(out.path());
    let t = file(&d);

    // Opening twice is the same session; the sidebar names it "Help: <title>".
    let (code, first) = post(
        &d,
        &format!("/tasks/{}/help", t.0),
        json!({"item": "APPLE_P12"}),
    );
    assert_eq!(code, 200, "{first}");
    let sid = first["session"]["id"].as_u64().unwrap();
    assert_eq!(first["session"]["kind"], help::KIND);
    assert_eq!(first["session"]["created"], true);
    assert_eq!(
        first["session"]["title"],
        "Help: Release secrets for the train"
    );
    let again = help::open_session(&d, t, None, "brian").unwrap();
    assert_eq!(again["session"]["id"].as_u64(), Some(sid));
    assert_eq!(again["session"]["created"], false);

    // An item the task does not have is refused.
    assert_eq!(
        help::open_session(&d, t, Some("NOPE"), "brian")
            .unwrap_err()
            .0,
        404
    );

    // Advise-only: the session cannot be given write access.
    let write = usersession::Settings {
        access: Some("write".into()),
        ..Default::default()
    };
    assert!(usersession::settings(&d, sid, &write, "brian").is_err());

    usersession::post(&d, sid, "Keychain Access greys out the export", "brian").unwrap();
    wait_for("the help reply", 60, || {
        d.store
            .owner_session(sid)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= 1)
            && d.store
                .owner_messages(sid, 0)
                .unwrap()
                .iter()
                .any(|m| m.text.contains("instructions revised: APPLE_P12"))
    });

    // The first prompt holds the task, every item with its status, and the stuck item.
    let prompt = std::fs::read_to_string(out.path().join("prompt.txt")).unwrap();
    assert!(prompt.contains(&format!("task #{}", t.0)), "{prompt}");
    assert!(prompt.contains("Release secrets for the train"), "{prompt}");
    assert!(
        prompt.contains("- APPLE_P12 (scope env:release): can't verify"),
        "{prompt}"
    );
    assert!(
        prompt.contains("- ASC_KEY_ID (scope var): can't verify"),
        "{prompt}"
    );
    assert!(prompt.contains("stuck on item APPLE_P12"), "{prompt}");
    assert!(prompt.contains("Keychain Access greys out the export"));
    assert!(prompt.contains("rotate"), "{prompt}");

    // The agent ran as the advise-only kind, in a checkout that is not the project's directory.
    let kind = std::fs::read_to_string(out.path().join("kind.txt")).unwrap();
    assert_eq!(kind, "owner_action_help");
    let pwd = std::fs::read_to_string(out.path().join("pwd.txt")).unwrap();
    assert!(pwd.contains("owner-action-help"), "{pwd}");

    // `revise_item` changed what the task view shows; nothing was ticked.
    assert_eq!(
        item_how(&d, t, "APPLE_P12"),
        (
            "Export it from My Certificates as a .p12 file".to_string(),
            "base64".to_string(),
            "the release workflow imports it".to_string()
        )
    );
    let w = d.world().unwrap();
    assert!(w.owner_ticks.get(&t).is_none_or(|s| s.is_empty()));
    drop(w);

    // Ending the session removes its checkout.
    usersession::end(&d, sid, "brian").unwrap();
    assert!(!std::path::Path::new(pwd.trim()).exists());
}

#[test]
fn help_on_a_code_task_or_a_closed_one_is_refused_and_print_prompt_opens_nothing() {
    let out = tempfile::tempdir().unwrap();
    let (_s, d) = world(out.path());
    let code = file_task(&d, "A code task");
    let (status, v) = post(&d, &format!("/tasks/{}/help", code.0), json!({}));
    assert_eq!(status, 409, "{v}");
    assert!(help::open_session(&d, code, None, "brian").is_err());

    let t = file(&d);
    let (status, v) = post(
        &d,
        &format!("/tasks/{}/help", t.0),
        json!({"item": "ASC_KEY_ID", "print_prompt": true}),
    );
    assert_eq!(status, 200, "{v}");
    let p = v["prompt"].as_str().unwrap();
    assert!(p.contains("stuck on item ASC_KEY_ID") && p.contains("Release secrets"));
    assert!(help::open_of(&d, t).is_none());

    // Someone other than the owner is refused.
    let d2 = d.clone();
    let (status, _) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/tasks/{}/help", t.0))
                .header("content-type", "application/json")
                .header("x-mason-as", "mallory")
                .body(axum::body::Body::from("{}"))
                .unwrap();
            let r = mason_daemon::http::api_router(d2)
                .oneshot(req)
                .await
                .unwrap();
            (r.status().as_u16(), ())
        });
    assert_eq!(status, 403);

    // A closed owner-action task is refused.
    d.emit(EventKind::ClosedNoChange {
        task: t,
        reason: "done".into(),
    })
    .unwrap();
    assert_eq!(help::open_session(&d, t, None, "brian").unwrap_err().0, 409);
}
