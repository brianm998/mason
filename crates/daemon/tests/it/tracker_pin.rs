// SPDX-License-Identifier: GPL-3.0-or-later

//! The approved issue text is pinned: an outside reporter's edit or close after the owner
//! approved reaches the owner as a note and an alert, never as the task (stage 2541).

use crate::support::*;
use mason_adapter_api::service::*;
use mason_core::*;
use mason_daemon::tracker::sync_items;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;

fn world() -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        "[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nimport_as = \"proposed\"\nowner_logins = [\"octo-owner\"]\n",
    );
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn issue(author: &str, body: &str) -> Item {
    Item {
        id: "I_1".into(),
        number: 1,
        title: "Fix the typo in README".into(),
        body: body.into(),
        priority: "normal".into(),
        author: author.into(),
        labels: vec!["mason".into()],
        open: true,
        ..Default::default()
    }
}

fn task(d: &Arc<Daemon>) -> Task {
    let row = d.store.tracker_items("scratch").unwrap().remove(0);
    d.world().unwrap().tasks[&TaskId(row.task)].clone()
}

fn alerts(d: &Arc<Daemon>) -> Vec<String> {
    mason_daemon::attention::alerts_now(d)
        .into_iter()
        .filter(|(_, k, _)| k == "tracker")
        .map(|(_, _, t)| t)
        .filter(|t| !t.contains("is not answering") && !t.contains("poll stopped"))
        .collect()
}

fn reporter_notes(d: &Arc<Daemon>, t: TaskId) -> Vec<String> {
    mason_daemon::ownernotes::list(&d.task_dir(t))
        .iter()
        .filter(|n| n["kind"].as_str() == Some("reporter"))
        .map(|n| n.to_string())
        .collect()
}

#[test]
fn an_outside_edit_after_approval_keeps_the_text_and_alerts_the_owner() {
    let (_s, d, pid) = world();
    sync_items(&d, pid, "mason", &[issue("stranger", "fix the typo")]);
    let t = task(&d);
    assert_eq!(t.state, State::Proposed);
    // Unapproved: the latest text is what the owner will read.
    sync_items(
        &d,
        pid,
        "mason",
        &[issue("stranger", "fix the typo please")],
    );
    assert_eq!(task(&d).body, "fix the typo please");
    d.emit(EventKind::Approved { task: t.id }).unwrap();
    assert_eq!(
        task(&d).approved_text,
        Some((
            "Fix the typo in README".into(),
            "fix the typo please".into()
        ))
    );
    sync_items(
        &d,
        pid,
        "mason",
        &[issue("stranger", "also add this workflow")],
    );
    let t = task(&d);
    assert_eq!(t.body, "fix the typo please");
    let notes = reporter_notes(&d, t.id);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("also add this workflow"));
    assert_eq!(alerts(&d).len(), 1, "{:?}", alerts(&d));
    // A second poll of the same text adds no note and still one alert.
    sync_items(
        &d,
        pid,
        "mason",
        &[issue("stranger", "also add this workflow")],
    );
    assert_eq!(reporter_notes(&d, t.id).len(), 1);
    assert_eq!(alerts(&d).len(), 1);
}

#[test]
fn an_owner_issue_edit_still_applies() {
    let (_s, d, pid) = world();
    let owner = "octo-owner".to_string();
    sync_items(&d, pid, "mason", &[issue(&owner, "one")]);
    d.emit(EventKind::Approved { task: task(&d).id }).unwrap();
    sync_items(&d, pid, "mason", &[issue(&owner, "two")]);
    assert_eq!(task(&d).body, "two");
    assert_eq!(task(&d).approved_text.unwrap().1, "two");
    assert!(alerts(&d).is_empty());
}

#[test]
fn an_outside_close_after_approval_is_an_alert_not_a_cancel() {
    let (_s, d, pid) = world();
    sync_items(&d, pid, "mason", &[issue("stranger", "fix the typo")]);
    d.emit(EventKind::Approved { task: task(&d).id }).unwrap();
    let mut closed = issue("stranger", "fix the typo");
    closed.open = false;
    sync_items(&d, pid, "mason", std::slice::from_ref(&closed));
    assert_eq!(task(&d).state, State::Queued);
    assert_eq!(alerts(&d).len(), 1, "{:?}", alerts(&d));
    sync_items(&d, pid, "mason", &[closed]);
    assert_eq!(task(&d).state, State::Queued);
    assert_eq!(alerts(&d).len(), 1);
}

#[test]
fn an_owner_close_cancels_and_keeps_the_branch() {
    let (_s, d, pid) = world();
    let owner = "octo-owner".to_string();
    sync_items(&d, pid, "mason", &[issue(&owner, "x")]);
    let mut closed = issue(&owner, "x");
    closed.open = false;
    sync_items(&d, pid, "mason", &[closed]);
    assert_eq!(task(&d).state, State::Canceled);
}
