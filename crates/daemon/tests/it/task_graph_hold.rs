// SPDX-License-Identifier: GPL-3.0-or-later

//! The task graph draws the file hold (#2253): a queued task held back because a landing task
//! changes a file it names gets a "hold" edge from that task, and lists it under `needs`.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use support::*;

const SHARED: &str = "src/shared.rs";

fn file(d: &Arc<Daemon>, title: &str, body: &str, explored: bool) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: body.into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored,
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
        .unwrap()
}

/// Task A in landing, its branch changing `SHARED`; task B queued and explored, naming it.
fn fixture(hold_back_secs: u64) -> (Scratch, Arc<Daemon>, TaskId, TaskId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        &format!("hold_back_secs = {hold_back_secs}"),
    );
    let d = s.start();
    // Nothing moves on its own: B stays queued and A stays in landing.
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    mason_daemon::attention::pause(&d, "", "landing", "test", 3600).unwrap();
    let a = file(&d, "changes the shared file", "", false);
    let branch = format!("mason/scratch/t{}", a.0);
    sh(&s.repo, &["checkout", "-q", "-b", &branch, "origin/main"]);
    std::fs::create_dir_all(s.repo.join("src")).unwrap();
    std::fs::write(s.repo.join(SHARED), "pub fn x() {}\n").unwrap();
    sh(&s.repo, &["add", "-A"]);
    sh(&s.repo, &["commit", "-q", "-m", "shared"]);
    sh(&s.repo, &["checkout", "-q", "owner-work"]);
    let def = d.current_def(d.world().unwrap().tasks[&a].project);
    d.emit(EventKind::Admitted {
        task: a,
        entry: Some(Entry {
            def: def.hash.clone(),
            step: "land".into(),
            state: State::Landing,
            route: Route::Explore,
        }),
    })
    .unwrap();
    assert_eq!(state_of(&d, a), State::Landing);
    let b = file(
        &d,
        "also changes it",
        &format!("**Change**\nEdit `{SHARED}`.\n"),
        true,
    );
    assert_eq!(state_of(&d, b), State::Queued);
    (s, d, a, b)
}

fn graph(d: &Arc<Daemon>) -> mason_protocol::TaskGraphView {
    let w = d.world().unwrap();
    mason_daemon::task_graph_view::task_graph(&mason_daemon::views::Ctx::new(d, &w), "scratch")
}

#[test]
fn a_file_hold_draws_a_hold_edge_and_lists_the_task_waited_for() {
    let (_s, d, a, b) = fixture(7200);
    let g = graph(&d);
    let nb = g.nodes.iter().find(|n| n.id == b.0).expect("B is a card");
    assert!(
        nb.status_text.starts_with(&format!("Waits for #{}", a.0)),
        "the status line names the hold: {:?}",
        nb.status_text
    );
    let holds: Vec<_> = g.edges.iter().filter(|e| e.kind == "hold").collect();
    assert_eq!(holds.len(), 1, "{:?}", g.edges);
    assert_eq!((holds[0].from, holds[0].to), (a.0, b.0));
    assert_eq!(nb.needs.len(), 1, "{:?}", nb.needs);
    assert_eq!(nb.needs[0].id, a.0);
    assert_eq!(nb.needs[0].title, "changes the shared file");
    assert_eq!(nb.needs[0].state, "landing");
}

#[test]
fn without_a_hold_there_is_no_hold_edge() {
    let (_s, d, a, b) = fixture(0);
    let g = graph(&d);
    assert!(g.edges.iter().all(|e| e.kind != "hold"), "{:?}", g.edges);
    if let Some(nb) = g.nodes.iter().find(|n| n.id == b.0) {
        assert!(nb.needs.iter().all(|n| n.id != a.0), "{:?}", nb.needs);
    }
}
