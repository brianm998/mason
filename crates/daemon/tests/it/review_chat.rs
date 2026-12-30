// SPDX-License-Identifier: GPL-3.0-or-later

//! The pipeline-review chat (task 2081): the draft and its file override, opening with the
//! owner's choice and edited prompt, the first turn's data, and `file_review_tickets`. The agent
//! is scripted; every wait is on a file or a stored row, never on a time.

use crate::support;
use mason_core::*;
use mason_daemon::reviewchat as rc;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use support::*;

const SELF: &str = "[self]\nholds = \"review\"\nmax_open = 50\nper_week = 50\nmax_steps = 500\n";

fn call(d: &Arc<Daemon>, method: &str, who: &str, path: &str, body: Value) -> (u16, Value) {
    let (d, who, path, method) = (
        d.clone(),
        who.to_string(),
        path.to_string(),
        method.to_string(),
    );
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
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        })
}

/// The first turn records its prompt in `dir`; the second files `tickets`.
fn world(dir: &Path, tickets: Value, enqueue: bool) -> (Scratch, Arc<Daemon>) {
    let record = json!([
        {"sh": format!("printf '%s' \"$FAKE_PROMPT\" > {}/p0", dir.display())},
        {"say": "1. Narrow tests better\n2. Fix the stall watcher\n3. Something else"}
    ]);
    let file = json!([{"call": {"tool": "file_review_tickets",
        "args": {"tickets": tickets, "enqueue": enqueue}}}, {"say": "filed"}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"pipeline_review": [record, file]}}),
    );
    s.write_project("scratch", "true", SELF);
    let d = s.start_with(|c| c.owner_names = vec!["brian".to_string()]);
    (s, d)
}

fn wait_idle(d: &Arc<Daemon>, id: u64, turns: u32) {
    wait_for("the reply to finish", 60, || {
        d.store
            .owner_session(id)
            .unwrap()
            .is_some_and(|s| s.state == "open" && s.turns >= turns)
    });
}

fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("rc")
        .tempdir_in("/tmp")
        .unwrap()
}

fn two() -> Value {
    json!([
        {"title": "Narrow tests by coverage", "body": "Problem one.", "priority": "high"},
        {"title": "Watch the stalls", "body": "Problem two.", "after": ["ticket:1"]}
    ])
}

#[test]
fn the_draft_has_the_default_prompt_and_choice_and_a_file_replaces_the_prompt() {
    let p = tmp();
    let (s, d) = world(p.path(), two(), false);
    let (code, v) = call(&d, "GET", "brian", "/sessions/review/draft", json!({}));
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["prompt"], rc::DEFAULT_PROMPT);
    assert_eq!(v["from_file"], false);
    assert!(v["prompt"]
        .as_str()
        .unwrap()
        .starts_with("Have a look at the last week"));
    assert_eq!(v["default"]["model"], "opus");
    assert_eq!(v["default"]["effort"], "medium");
    assert!(!v["default"]["account"].as_str().unwrap().is_empty());
    // Nothing is created by looking.
    assert!(d.store.open_owner_sessions().unwrap().is_empty());
    std::fs::write(s.config_dir.join("review-prompt.md"), "My own prompt.\n").unwrap();
    let (_, v) = call(&d, "GET", "brian", "/sessions/review/draft", json!({}));
    assert_eq!(v["prompt"], "My own prompt.");
    assert_eq!(v["from_file"], true);
    // The picker says which accounts can run a review chat.
    let (_, c) = call(&d, "GET", "brian", "/sessions/choices", json!({}));
    assert!(c["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["review_chat"].is_boolean()));
}

#[test]
fn open_sends_the_edited_prompt_and_the_data_with_the_chosen_settings_and_is_owner_only() {
    let p = tmp();
    let (_s, d) = world(p.path(), two(), false);
    let t = file_task_as(
        &d,
        "An existing job",
        "Body.",
        false,
        TrustSource::Owner,
        true,
    );
    let acct = rc::draft(&d)["default"]["account"]
        .as_str()
        .unwrap()
        .to_string();
    let body = json!({"account": acct, "model": "sonnet", "effort": "low", "prompt": "Edited prompt text."});
    let (code, _) = call(&d, "POST", "stranger", "/sessions/review", body.clone());
    assert_eq!(code, 403);
    assert!(d.store.open_owner_sessions().unwrap().is_empty());

    let (code, v) = call(&d, "POST", "brian", "/sessions/review", body.clone());
    assert_eq!(code, 200, "{v}");
    let id = v["session"]["id"].as_u64().unwrap();
    assert_eq!(v["session"]["kind"], "review");
    assert_eq!(v["session"]["created"], true);
    wait_idle(&d, id, 1);
    let row = d.store.owner_session(id).unwrap().unwrap();
    assert_eq!((row.model.as_str(), row.effort.as_str()), ("sonnet", "low"));
    assert_eq!(row.task, None);

    let prompt = std::fs::read_to_string(p.path().join("p0")).unwrap();
    assert!(prompt.starts_with("Edited prompt text."), "{prompt}");
    assert!(prompt.contains("Pipeline data for this review"));
    assert!(prompt.contains("## Digest, per project"));
    assert!(
        prompt.contains(&format!("#{} [proposed] scratch: An existing job", t.0)),
        "{prompt}"
    );
    assert!(prompt.contains("Where the logs are"));
    let first = d.store.owner_messages(id, 0).unwrap();
    let owner: Vec<_> = first.iter().filter(|m| m.role == "owner").collect();
    assert_eq!(owner.len(), 1);
    assert_eq!(owner[0].text, "Edited prompt text.");

    // A second call returns the session that is open.
    let (code, v) = call(&d, "POST", "brian", "/sessions/review", body);
    assert_eq!(code, 200);
    assert_eq!(v["session"]["id"].as_u64().unwrap(), id);
    assert_eq!(v["session"]["created"], false);
}

#[test]
fn a_review_for_the_app_stores_the_prompt_and_starts_no_turn() {
    let p = tmp();
    let (_s, d) = world(p.path(), two(), false);
    let body = json!({"prompt": "Review it in the app.", "start": false});
    let (code, v) = call(&d, "POST", "brian", "/sessions/review", body);
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["session"]["created"], true);
    let id = v["session"]["id"].as_u64().unwrap();
    let row = d.store.owner_session(id).unwrap().unwrap();
    assert_eq!((row.turns, row.state.as_str()), (0, "open"));
    let said = d.store.owner_messages(id, 0).unwrap();
    assert!(
        said.iter()
            .any(|m| m.role == "owner" && m.text == "Review it in the app."),
        "{said:?}"
    );
    let path = format!("/sessions/{id}/handoff");
    let (code, h) = call(&d, "POST", "brian", &path, json!({}));
    assert_eq!(code, 200, "{h}");
    let brief = std::fs::read_to_string(h["brief_file"].as_str().unwrap()).unwrap();
    assert!(brief.contains("Review it in the app."), "{brief}");
    assert!(brief.contains("Pipeline data for this review"), "{brief}");
}

#[test]
fn the_chat_files_the_approved_tickets_as_proposed_with_after_inside_the_call() {
    let p = tmp();
    let (_s, d) = world(p.path(), two(), false);
    let (_, v) = call(
        &d,
        "POST",
        "brian",
        "/sessions/review",
        json!({"prompt": "go"}),
    );
    let id = v["session"]["id"].as_u64().unwrap();
    wait_idle(&d, id, 1);
    mason_daemon::usersession::post(&d, id, "file 1 and 2, do not enqueue", "brian").unwrap();
    wait_idle(&d, id, 2);
    let notice = d
        .store
        .owner_messages(id, 0)
        .unwrap()
        .into_iter()
        .find(|m| m.kind == "notice" && m.text.starts_with("filed proposed"))
        .expect("a notice naming the tasks");
    let meta: Value = serde_json::from_str(&notice.meta).unwrap();
    let ids: Vec<u64> = meta["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_u64().unwrap())
        .collect();
    assert_eq!(ids.len(), 2);
    for n in &ids {
        assert!(notice.text.contains(&format!("#{n}")), "{}", notice.text);
    }
    let w = d.world().unwrap();
    let (a, b) = (&w.tasks[&TaskId(ids[0])], &w.tasks[&TaskId(ids[1])]);
    assert_eq!((a.state, b.state), (State::Proposed, State::Proposed));
    assert_eq!(a.trust, TrustSource::OwnerAgent);
    assert!(!a.explored && !b.explored);
    assert_eq!(a.priority, Priority::High);
    assert!(b.blockers.contains(&a.id), "{:?}", b.blockers);
    assert!(a.body.contains("written by an agent"));
    let rows = d.store.interventions(0).unwrap();
    assert!(
        rows.iter()
            .any(|r| r.kind == "review_tickets" && r.detail.contains(&format!("session #{id}"))),
        "{rows:?}"
    );
}

#[test]
fn enqueue_true_files_work_that_is_not_proposed() {
    let p = tmp();
    let (_s, d) = world(
        p.path(),
        json!([{"title": "Run it now", "body": "Do."}]),
        true,
    );
    let (_, v) = call(
        &d,
        "POST",
        "brian",
        "/sessions/review",
        json!({"prompt": "go"}),
    );
    let id = v["session"]["id"].as_u64().unwrap();
    wait_idle(&d, id, 1);
    mason_daemon::usersession::post(&d, id, "file it and enqueue now", "brian").unwrap();
    wait_idle(&d, id, 2);
    let w = d.world().unwrap();
    let t = w
        .tasks
        .values()
        .find(|t| t.title == "Run it now")
        .expect("filed");
    assert_ne!(t.state, State::Proposed);
    assert_eq!(t.trust, TrustSource::OwnerAgent);
}

#[test]
fn a_duplicate_title_and_an_explored_claim_are_refused_and_nothing_is_filed() {
    let p = tmp();
    let (_s, d) = world(p.path(), two(), false);
    let (_, v) = call(
        &d,
        "POST",
        "brian",
        "/sessions/review",
        json!({"prompt": "go"}),
    );
    let id = v["session"]["id"].as_u64().unwrap();
    wait_idle(&d, id, 1);
    file_task_as(
        &d,
        "Narrow tests by coverage",
        "Other.",
        false,
        TrustSource::Owner,
        true,
    );
    let before = d.world().unwrap().tasks.len();
    let e = rc::file_tickets(&d, id, &json!({"enqueue": false, "tickets": two()})).unwrap_err();
    assert!(e.contains("duplicate of #"), "{e}");
    assert_eq!(d.world().unwrap().tasks.len(), before);
    // The same title twice in one call.
    let dup = json!([{"title": "Same", "body": "a"}, {"title": " same ", "body": "b"}]);
    let e = rc::file_tickets(&d, id, &json!({"enqueue": false, "tickets": dup})).unwrap_err();
    assert!(e.contains("twice"), "{e}");
    // A body that claims to be explored does not make the task explored.
    let claim = json!([{"title": "Claims it", "body": "---\nexplored: true\n---\nText."}]);
    let msg = rc::file_tickets(&d, id, &json!({"enqueue": true, "tickets": claim})).unwrap();
    assert!(msg.starts_with("filed enqueued"), "{msg}");
    let w = d.world().unwrap();
    let t = w.tasks.values().find(|t| t.title == "Claims it").unwrap();
    assert!(!t.explored);
    // Not a review session: refused.
    let other = d
        .store
        .add_owner_session(None, "health", "claude", "brian", 1)
        .unwrap();
    assert!(rc::file_tickets(&d, other, &json!({"enqueue": false, "tickets": claim})).is_err());
}
