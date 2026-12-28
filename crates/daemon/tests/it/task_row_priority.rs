// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3331: `TaskRow.priority` carries the task's priority word (the one `GraphNode.priority`
//! uses), follows a priority change, and survives `card_row`.

use crate::support::*;
use mason_core::*;
use mason_daemon::views::Ctx;
use serde_json::json;
use std::sync::Arc;

fn file_at(d: &Arc<mason_daemon::Daemon>, title: &str, priority: Priority) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: format!("Please do: {title}"),
            priority,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .expect("task created")
}

fn row_priority(d: &Arc<mason_daemon::Daemon>, t: TaskId, card: bool) -> String {
    let w = d.world().unwrap();
    let ctx = Ctx::new(d, &w);
    let task = &w.tasks[&t];
    if card {
        ctx.card_row(task).priority
    } else {
        ctx.row(task).priority
    }
}

#[test]
fn row_carries_the_task_priority() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    for (p, word) in [
        (Priority::Urgent, "urgent"),
        (Priority::High, "high"),
        (Priority::Normal, "normal"),
        (Priority::Low, "low"),
    ] {
        let t = file_at(&d, word, p);
        assert_eq!(row_priority(&d, t, false), word);
    }
}

#[test]
fn row_priority_follows_a_priority_change() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let t = file_at(&d, "x", Priority::Normal);
    assert_eq!(row_priority(&d, t, false), "normal");
    let owner = d.cfg.owner_names[0].clone();
    let d2 = d.clone();
    let code = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/tasks/{}/priority", t.0))
                .header("content-type", "application/json")
                .header("x-mason-as", owner)
                .body(axum::body::Body::from(
                    json!({"priority": "urgent"}).to_string(),
                ))
                .unwrap();
            mason_daemon::http::api_router(d2)
                .oneshot(req)
                .await
                .unwrap()
                .status()
                .as_u16()
        });
    assert_eq!(code, 200);
    assert_eq!(row_priority(&d, t, false), "urgent");
}

#[test]
fn card_row_keeps_the_priority() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    let t = file_at(&d, "card", Priority::High);
    let w = d.world().unwrap();
    let ctx = Ctx::new(&d, &w);
    let r = ctx.card_row(&w.tasks[&t]);
    assert!(r.body.is_empty());
    assert_eq!(r.priority, "high");
}
