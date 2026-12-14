// SPDX-License-Identifier: GPL-3.0-or-later

//! #1750: the owner approves a refine brief's split and one issue becomes several tasks.
//! A real daemon with claims paused (the children are never run); the brief is written as the
//! refine pass stores it, and the children's states are driven by events.

use crate::support::*;
use mason_adapter_api::service::*;
use mason_core::*;
use mason_daemon::refine;
use mason_daemon::tracker::{mirror_out, sync_items, sync_with_rule};
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fake {
    sent: Mutex<Vec<(u64, String, bool)>>,
}

impl TrackerAdapter for Fake {
    fn name(&self) -> &'static str {
        "fake-tracker"
    }
    fn capabilities(&self) -> TrackerCaps {
        TrackerCaps {
            comments: true,
            ..Default::default()
        }
    }
    fn list(&self, _etag: Option<&str>) -> Result<Listing, ApiError> {
        Ok(Listing::NotModified)
    }
    fn mirror(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.sent
            .lock()
            .unwrap()
            .push((item.number, note.into(), false));
        Ok(())
    }
    fn close(&self, item: &Item, note: &str) -> Result<(), ApiError> {
        self.sent
            .lock()
            .unwrap()
            .push((item.number, note.into(), true));
        Ok(())
    }
}

fn issue(n: u64, open: bool, labels: &[&str]) -> Item {
    Item {
        id: format!("I_{n}"),
        number: n,
        title: format!("Issue {n}"),
        body: "the whole issue, as the stranger wrote it".into(),
        priority: "normal".into(),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        author: "stranger".into(),
        open,
        created_ms: 1_000 + n,
        ..Default::default()
    }
}

fn part(title: &str, file: &str, after: Value, priority: &str) -> Value {
    json!({"title": title, "after": after, "problem": "p", "cause": "src/a.rs:1", "change": "c",
        "touches": [file], "exit_test": "cargo test", "priority": priority})
}

struct W {
    s: Scratch,
    d: Arc<Daemon>,
    pid: ProjectId,
    parent: TaskId,
}

fn setup(require_label: bool) -> W {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        &format!("[tracker]\nkind = \"github\"\napi = \"http://127.0.0.1:1\"\nrepo = \"o/r\"\ntoken = \"env:MASON_NO_SUCH_TOKEN\"\ninterval_s = 3600\nimport_as = \"proposed\"\nrequire_label = {require_label}\n"),
    );
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    sync(&d, pid, require_label, &[issue(7, true, &["mason"])]);
    let row = d
        .store
        .tracker_items("scratch")
        .unwrap()
        .into_iter()
        .find(|r| r.number == 7)
        .unwrap();
    let parent = TaskId(row.task);
    let at = mason_daemon::daemon::now_ms();
    let dir = d.task_dir(parent);
    std::fs::create_dir_all(&dir).unwrap();
    mason_daemon::ownernotes::append_as(&dir, at, "note", "mind the old API", "owner", "me");
    let brief = json!({"at_ms": at + 1, "basis_ms": at + 1, "verdict": "split", "approved": false,
        "brief": {"summary": "three things", "why_split": "separate", "touches": ["src/a.rs", "src/b.rs", "src/c.rs"],
            "parts": [
                part("first", "src/a.rs", json!([]), "high"),
                part("second", "src/b.rs", json!([0]), "normal"),
                part("third", "src/c.rs", json!([0, 1]), "low")]}});
    std::fs::write(dir.join(refine::BRIEF_FILE), brief.to_string()).unwrap();
    W { s, d, pid, parent }
}

fn sync(d: &Arc<Daemon>, pid: ProjectId, require_label: bool, items: &[Item]) {
    if require_label {
        sync_with_rule(d, pid, "mason", true, "o/r", items, None);
    } else {
        sync_items(d, pid, "mason", items);
    }
}

fn kids(w: &W) -> Vec<TaskId> {
    w.d.store.tracker_item_tasks("scratch").unwrap()[&7]
        .iter()
        .map(|k| TaskId(*k))
        .collect()
}

fn approve(w: &W) -> Vec<TaskId> {
    refine::approve_split(&w.d, w.parent).unwrap()
}

fn land(d: &Arc<Daemon>, t: TaskId) {
    let def = d.current_def(d.world().unwrap().tasks[&t].project);
    d.emit(EventKind::Admitted {
        task: t,
        entry: Some(Entry {
            def: def.hash.clone(),
            step: "land".into(),
            state: State::Landing,
            route: Route::Explore,
        }),
    })
    .unwrap();
    d.emit(EventKind::StepSucceeded {
        task: t,
        next: Some(Next {
            step: String::new(),
            state: State::Landed,
        }),
    })
    .unwrap();
}

fn fail(d: &Arc<Daemon>, t: TaskId) {
    let def = d.current_def(d.world().unwrap().tasks[&t].project);
    d.emit(EventKind::Admitted {
        task: t,
        entry: Some(Entry {
            def: def.hash.clone(),
            step: "develop".into(),
            state: State::Developing,
            route: Route::Explore,
        }),
    })
    .unwrap();
    d.emit(EventKind::StepFailed {
        task: t,
        reason: "broke".into(),
        class: Some(FailClass::Code),
        cause: None,
    })
    .unwrap();
}

fn cancel(d: &Arc<Daemon>, t: TaskId) {
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
}

fn st(d: &Arc<Daemon>, t: TaskId) -> State {
    d.world().unwrap().tasks[&t].state
}

fn reasons(d: &Arc<Daemon>, pid: ProjectId) -> Vec<String> {
    d.tracker_pending(pid)
        .into_iter()
        .map(|w| w.reason)
        .collect()
}

fn sent(f: &Fake) -> Vec<(u64, String, bool)> {
    f.sent.lock().unwrap().clone()
}

#[test]
fn approving_a_split_files_queued_explored_children_in_order_and_the_parent_is_an_umbrella() {
    let w = setup(false);
    let who = w.d.cfg.owner_names[0].clone();
    let (code, v) = call(
        &w.d,
        &who,
        &format!("/tasks/{}/approve", w.parent.0),
        json!({"split": true}),
    );
    assert_eq!(code, 200, "{v}");
    let k = kids(&w);
    assert_eq!(k.len(), 3);
    assert_eq!(
        v["split_into"],
        json!(k.iter().map(|t| t.0).collect::<Vec<_>>())
    );
    let world = w.d.world().unwrap();
    let t: Vec<&Task> = k.iter().map(|id| &world.tasks[id]).collect();
    for c in &t {
        assert_eq!(c.state, State::Queued);
        assert!(c.explored && c.approved);
        assert_eq!(c.trust, TrustSource::Outside);
        assert!(c.explored_counts());
    }
    assert!(t[0].blockers.is_empty());
    assert_eq!(
        t[1].blockers.iter().copied().collect::<Vec<_>>(),
        vec![k[0]]
    );
    assert_eq!(
        t[2].blockers.iter().copied().collect::<Vec<_>>(),
        vec![k[0], k[1]]
    );
    assert_eq!(
        t.iter().map(|c| c.priority).collect::<Vec<_>>(),
        vec![Priority::High, Priority::Normal, Priority::Low]
    );
    // The body is the part, with the issue as outside context; the notes came along.
    assert!(t[0].body.contains("Exit test: cargo test") && t[0].body.contains("the whole issue"));
    assert!(mason_daemon::ownernotes::list(&w.d.task_dir(k[1]))
        .iter()
        .any(|n| n["note"] == "mind the old API"));
    // Each child's plan is its part.
    for (c, f) in k.iter().zip(["src/a.rs", "src/b.rs", "src/c.rs"]) {
        let plan = std::fs::read_to_string(w.d.task_dir(*c).join("plan.json")).unwrap();
        assert_eq!(
            mason_daemon::file_hold::plan_files(&plan),
            vec![f.to_string()]
        );
        assert!(mason_adapter_api::contract::validate(
            "submit_plan",
            &serde_json::from_str(&plan).unwrap()
        )
        .is_ok());
    }
    // The parent is terminal, with the children named; the row still points at it.
    let p = &world.tasks[&w.parent];
    assert_eq!(p.state, State::Canceled);
    assert_eq!(p.split_into, k);
    let row = w.d.store.tracker_items("scratch").unwrap().remove(0);
    assert_eq!(row.task, w.parent.0);
    // No "linked to a canceled task" alert for it.
    sync(&w.d, w.pid, false, &[issue(7, true, &["mason"])]);
    assert!(
        reasons(&w.d, w.pid).is_empty(),
        "{:?}",
        reasons(&w.d, w.pid)
    );
    w.d.store.verify().unwrap();
    // A restart keeps every link.
    let (s, k2) = (w.s, k.clone());
    drop(w.d);
    let d2 = s.start();
    let links = d2.store.tracker_item_tasks("scratch").unwrap();
    assert_eq!(links[&7], k2.iter().map(|t| t.0).collect::<Vec<_>>());
    assert_eq!(d2.world().unwrap().tasks[&w.parent].split_into, k2);
}

#[test]
fn edits_and_dropped_parts_before_approval_are_what_gets_filed() {
    let w = setup(false);
    let dir = w.d.task_dir(w.parent);
    let (mut parts, edited) = refine::split_parts(&dir).unwrap();
    assert!(!edited);
    parts[0]["title"] = json!("first, reworded");
    parts[0]["priority"] = json!("urgent");
    parts[1]["drop"] = json!(true);
    refine::save_split_edit(&dir, &parts).unwrap();
    let (kept, edited) = refine::split_parts(&dir).unwrap();
    assert!(edited && kept.len() == 2);
    // The third part's dependency on the dropped one is gone, the one on the first is renumbered.
    assert_eq!(kept[1]["after"], json!([0]));
    let k = approve(&w);
    assert_eq!(k.len(), 2);
    let world = w.d.world().unwrap();
    assert_eq!(world.tasks[&k[0]].title, "first, reworded");
    assert_eq!(world.tasks[&k[0]].priority, Priority::Urgent);
    assert_eq!(world.tasks[&k[1]].title, "third");
    assert_eq!(
        world.tasks[&k[1]]
            .blockers
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![k[0]]
    );
    // A cycle or an empty split is refused.
    assert!(refine::normalize_parts(&[]).is_err());
    let cyc = [
        part("a", "src/a.rs", json!([1]), "low"),
        part("b", "src/b.rs", json!([0]), "low"),
    ];
    assert!(refine::normalize_parts(&cyc).is_err());
}

#[test]
fn the_issue_gets_one_split_comment_and_closes_after_the_last_child_lands() {
    let w = setup(false);
    let k = approve(&w);
    let f = Fake::default();
    mirror_out(&w.d, w.pid, &f);
    mirror_out(&w.d, w.pid, &f);
    let s = sent(&f);
    assert_eq!(s.len(), 1, "{s:?}");
    assert!(s[0].1.starts_with("Split into 3 tasks:") && !s[0].2);
    land(&w.d, k[0]);
    land(&w.d, k[1]);
    mirror_out(&w.d, w.pid, &f);
    mirror_out(&w.d, w.pid, &f);
    let s = sent(&f);
    assert_eq!(s.len(), 3, "a comment for each landing, no close: {s:?}");
    assert!(s.iter().all(|x| !x.2));
    land(&w.d, k[2]);
    mirror_out(&w.d, w.pid, &f);
    mirror_out(&w.d, w.pid, &f);
    let s = sent(&f);
    assert_eq!(s.len(), 4, "{s:?}");
    assert!(s[3].2, "the last landing closes the issue");
    assert!(!w.d.store.tracker_items("scratch").unwrap()[0].open);
}

#[test]
fn a_canceled_child_does_not_hold_the_close() {
    let w = setup(false);
    let k = approve(&w);
    let f = Fake::default();
    land(&w.d, k[0]);
    cancel(&w.d, k[1]);
    mirror_out(&w.d, w.pid, &f);
    assert!(sent(&f).iter().all(|x| !x.2), "one child is still to come");
    cancel(&w.d, k[2]);
    mirror_out(&w.d, w.pid, &f);
    assert!(sent(&f).iter().any(|x| x.2), "{:?}", sent(&f));
}

#[test]
fn a_failed_child_keeps_the_issue_open_and_is_listed_until_the_owner_cancels_it() {
    let w = setup(false);
    let k = approve(&w);
    let f = Fake::default();
    fail(&w.d, k[0]);
    cancel(&w.d, k[1]);
    cancel(&w.d, k[2]);
    mirror_out(&w.d, w.pid, &f);
    assert!(
        sent(&f).iter().all(|x| !x.2),
        "a failed child keeps it open"
    );
    sync(&w.d, w.pid, false, &[issue(7, true, &["mason"])]);
    let r = reasons(&w.d, w.pid);
    assert!(
        r.iter()
            .any(|x| x.contains(&format!("split child #{} failed", k[0].0))),
        "{r:?}"
    );
}

#[test]
fn every_child_canceled_leaves_the_issue_open_as_abandoned() {
    let w = setup(false);
    let k = approve(&w);
    for c in &k {
        cancel(&w.d, *c);
    }
    let f = Fake::default();
    mirror_out(&w.d, w.pid, &f);
    assert!(sent(&f).iter().all(|x| !x.2));
    sync(&w.d, w.pid, false, &[issue(7, true, &["mason"])]);
    let r = reasons(&w.d, w.pid);
    assert!(r.iter().any(|x| x.starts_with("split abandoned")), "{r:?}");
}

#[test]
fn relabelling_a_split_issue_imports_nothing_and_it_is_not_a_candidate() {
    let w = setup(true);
    approve(&w);
    let before = w.d.world().unwrap().tasks.len();
    sync(&w.d, w.pid, true, &[issue(7, true, &[])]);
    sync(&w.d, w.pid, true, &[issue(7, true, &["mason"])]);
    assert_eq!(w.d.world().unwrap().tasks.len(), before);
    assert_eq!(w.d.store.tracker_items("scratch").unwrap().len(), 1);
    assert_eq!(
        w.d.store.tracker_items("scratch").unwrap()[0].task,
        w.parent.0
    );
    assert!(w.d.intake_candidates(w.pid).iter().all(|c| c.number != 7));
}

#[test]
fn closing_the_issue_leaves_the_outside_children_for_the_owner_to_cancel() {
    let w = setup(false);
    let k = approve(&w);
    land(&w.d, k[0]);
    sync(&w.d, w.pid, false, &[issue(7, false, &["mason"])]);
    assert_eq!(st(&w.d, k[0]), State::Landed);
    // The children are outside-trust: a close by the reporter is an alert, not a cancel.
    assert_ne!(st(&w.d, k[1]), State::Canceled);
    assert_ne!(st(&w.d, k[2]), State::Canceled);
}

#[test]
fn an_issue_edit_is_a_note_on_each_child_and_leaves_their_bodies() {
    let w = setup(false);
    let k = approve(&w);
    let bodies: Vec<String> = k.iter().map(|c| task_of(&w.d, *c).body).collect();
    let mut edited = issue(7, true, &["mason"]);
    edited.body = "the stranger changed their mind".into();
    sync(&w.d, w.pid, false, &[edited]);
    for (c, b) in k.iter().zip(&bodies) {
        assert_eq!(&task_of(&w.d, *c).body, b);
        let notes = mason_daemon::ownernotes::list(&w.d.task_dir(*c));
        assert!(
            notes.iter().any(|n| n["note"]
                .as_str()
                .unwrap_or("")
                .contains("changed their mind")
                && n["kind"] == "reporter"),
            "{notes:?}"
        );
    }
}

fn call(d: &Arc<Daemon>, who: &str, path: &str, body: Value) -> (u16, Value) {
    let (d, who, path) = (d.clone(), who.to_string(), path.to_string());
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
