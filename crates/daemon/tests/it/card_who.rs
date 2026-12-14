// SPDX-License-Identifier: GPL-3.0-or-later

//! s2649: a decision card says who acts. A diagnosis whose recommended option has `open_session`
//! and no steps is refused; the resubmitted card's option carries `who: "owner"` and a hand
//! step; answering it with `steps_run` applies the retry, so the task leaves Failed.

#![cfg(unix)]

use crate::support;
use mason_core::*;
use mason_daemon::attention;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use support::*;

fn post(d: &Arc<mason_daemon::Daemon>, who: &str, path: String) -> u16 {
    let d = d.clone();
    let who = who.to_string();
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
                .header("x-mason-as", who)
                .body(axum::body::Body::from("{}"))
                .unwrap();
            mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap()
                .status()
                .as_u16()
        })
}

fn card_args(options: Value) -> Value {
    json!([{"call": {"tool": "submit_diagnosis", "args": {
        "summary": "the push was refused by a hook; the owner must lift it by hand",
        "quote": "Push is rejected",
        "cause": "code_defect",
        "evidence_lines": ["rejected by the hook"],
        "options": options}}}])
}

#[test]
fn an_owner_option_without_steps_is_refused_and_the_resubmitted_card_says_who_acts() {
    let open = json!({"action": "open_session", "where": "task", "brief": "lift the hook"});
    let retry = json!({"action": "retry", "note": "the hook is lifted"});
    let cancel = json!({"label": "Cancel the task", "recommended": false, "action": "cancel"});
    let refused = card_args(json!([
        {"label": "You lift the hook, then MASON retries", "recommended": true,
         "actions": [open.clone(), retry.clone()]},
        cancel.clone()]));
    let fixed = card_args(json!([
        {"label": "You lift the hook, then MASON retries", "recommended": true,
         "owner_steps": [{"host": "any", "run": "", "why": "lift the pre-receive hook on the remote",
                          "expect": "a push is accepted"}],
         "actions": [retry]},
        cancel]));
    let mut script = happy_script();
    script["steps"]["diagnose"] = json!([refused, fixed]);
    let s = Scratch::new("test -f hello.txt", script);
    s.write_project(
        "scratch",
        "test -f hello.txt",
        "auto_retry = false\ndiagnose = false",
    );
    let hook = s.origin.join("hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        "#!/bin/sh\necho 'rejected by the hook' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let d = s.start();
    let owner = d.cfg.owner_names[0].clone();
    let t = file_task(&d, "Push is rejected");
    wait_for("the failure", 180, || task_of(&d, t).state == State::Failed);
    assert_eq!(post(&d, &owner, format!("/tasks/{}/diagnose", t.0)), 200);
    wait_for_reporting(
        "the resubmitted diagnosis and its card",
        180,
        || {
            let rows = d.store.diagnoses(Some(t.0)).unwrap();
            rows.len() == 1 && !rows[0].card.is_empty()
        },
        || {
            format!(
                "{:?}\n{}",
                d.store.diagnoses(Some(t.0)),
                describe_task(&d, t)
            )
        },
    );
    let rows = d.store.diagnoses(Some(t.0)).unwrap();
    let card: Value = serde_json::from_str(&rows[0].card).unwrap();
    assert_eq!(card["options"][0]["who"], "owner");
    assert_eq!(card["options"][1]["who"], "mason");
    assert_eq!(
        rows[0].status, "pending",
        "an owner option waits for the owner"
    );

    // The hook is lifted by hand; the owner presses Done.
    std::fs::remove_file(&hook).unwrap();
    let (c, h) = attention::card_of(&d, &task_of(&d, t)).expect("the card");
    assert_eq!(c.options[0].who, mason_adapter_api::card::Who::Owner);
    let run = json!({"version": 0, "steps": [{"status": "done"}]});
    attention::answer_with_steps(&d, t, "1", &h, &owner, None, Some(&run)).unwrap();
    wait_for("the task to leave Failed", 180, || {
        task_of(&d, t).state != State::Failed
    });
    assert_eq!(d.store.diagnoses(Some(t.0)).unwrap()[0].status, "applied");
}
