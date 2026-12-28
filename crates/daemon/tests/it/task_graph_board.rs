// SPDX-License-Identifier: GPL-3.0-or-later

//! `/views/task_graph?layout=` (#2755): a small graph is a timeline by default, `board` forces the
//! board layout, which carries `groups`, and `timeline` keeps the bands.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::{json, Value};
use std::sync::Arc;
use support::*;

fn file(d: &Arc<Daemon>, title: &str, after: Vec<TaskId>) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: after,
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
}

fn get(d: &Arc<Daemon>, path: &str) -> Value {
    let d = d.clone();
    let path = path.to_string();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            use tower::ServiceExt;
            let req = axum::http::Request::builder()
                .method("GET")
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap();
            let resp = mason_daemon::http::api_router(d)
                .oneshot(req)
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        })
}

fn empty(v: &Value) -> bool {
    v.as_array().is_none_or(|a| a.is_empty())
}

#[test]
fn the_layout_query_picks_the_board_and_fills_the_groups() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let a = file(&d, "first", vec![]);
    file(&d, "second", vec![a]);
    file(&d, "loose", vec![]);

    let auto = get(&d, "/views/task_graph?project=scratch");
    assert_eq!(auto["layout"], "timeline");
    assert!(empty(&auto["groups"]));
    assert!(!empty(&auto["bands"]));

    let b = get(&d, "/views/task_graph?project=scratch&layout=board");
    assert_eq!(b["layout"], "board");
    assert!(!empty(&b["groups"]));
    let kinds: Vec<&str> = b["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["kind"].as_str().unwrap())
        .collect();
    assert!(
        kinds.contains(&"cluster") && kinds.contains(&"pool"),
        "{kinds:?}"
    );
    assert!(!empty(&b["bands"]));

    let t = get(&d, "/views/task_graph?project=scratch&layout=timeline");
    assert_eq!(t["layout"], "timeline");
}

#[test]
fn the_board_sends_priority_bands_over_its_groups() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let a = file(&d, "first", vec![]);
    file(&d, "second", vec![a]);
    file(&d, "loose", vec![]);

    let b = get(&d, "/views/task_graph?project=scratch&layout=board");
    let bands = b["bands"].as_array().unwrap();
    let groups = b["groups"].as_array().unwrap();
    assert!(!bands.is_empty() && !groups.is_empty());
    let lane = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0);
    for g in groups {
        assert!(
            bands
                .iter()
                .any(|x| lane(x, "first_lane") <= lane(g, "first_lane")
                    && lane(g, "last_lane") <= lane(x, "last_lane")),
            "{g} is in no band"
        );
    }
}
