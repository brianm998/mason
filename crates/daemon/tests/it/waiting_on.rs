// SPDX-License-Identifier: GPL-3.0-or-later

//! #3057: `TaskRow.waiting_on` says what a waiting task waits on, so a card can fade: `landing`
//! (a file hold), `resource` (a broker wait), `other`, or "" (ready, waiting for the owner, or
//! held only by an `--after` blocker). A graph node carries the same row.

use crate::support;
use mason_core::*;
use mason_daemon::views::Ctx;
use mason_daemon::Daemon;
use mason_scheduler::{Needs, Rank};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use support::*;

const SHARED: &str = "src/shared.rs";

fn file_with(
    d: &Arc<Daemon>,
    title: &str,
    body: &str,
    explored: bool,
    blockers: Vec<TaskId>,
    not_before: Option<Timestamp>,
) -> TaskId {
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
            blockers,
            not_before,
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

fn started(hold_back_secs: u64) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project(
        "scratch",
        "true",
        &format!("hold_back_secs = {hold_back_secs}"),
    );
    let d = s.start();
    // Nothing moves on its own: queued tasks stay queued, a landing task stays in landing.
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    mason_daemon::attention::pause(&d, "", "landing", "test", 3600).unwrap();
    (s, d)
}

fn waiting_on(d: &Arc<Daemon>, id: TaskId) -> String {
    let w = d.world().unwrap();
    let ctx = Ctx::new(d, &w);
    ctx.row(&w.tasks[&id]).waiting_on
}

#[test]
fn a_task_held_by_a_file_hold_waits_on_landing_and_its_graph_node_says_so() {
    let (s, d) = started(7200);
    let a = file_with(&d, "changes the shared file", "", false, vec![], None);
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
    let b = file_with(
        &d,
        "also changes it",
        &format!("**Change**\nEdit `{SHARED}`.\n"),
        true,
        vec![],
        None,
    );
    assert_eq!(state_of(&d, b), State::Queued);
    assert_eq!(waiting_on(&d, b), "landing");
    let w = d.world().unwrap();
    let ctx = Ctx::new(&d, &w);
    let g = mason_daemon::task_graph_view::task_graph(&ctx, "scratch");
    let nb = g.nodes.iter().find(|n| n.id == b.0).expect("B is a card");
    assert_eq!(nb.row.as_ref().unwrap().waiting_on, "landing");
}

#[test]
fn a_task_waiting_on_a_full_slot_waits_on_a_resource() {
    let (_s, d) = started(0);
    d.broker.set_limit("widget", 1).unwrap();
    let alive = Arc::new(AtomicBool::new(true));
    let mut threads = vec![];
    let mut ids = vec![];
    for i in 0..2u64 {
        let t = file_with(&d, &format!("t{i}"), "x", false, vec![], None);
        ids.push(t);
        let (b, alive) = (d.broker.clone(), alive.clone());
        threads.push(std::thread::spawn(move || {
            let rank = Rank::new(false, 3, 0, 1, 1000 + i, false);
            let lease = b.acquire(
                t,
                "step",
                rank,
                Needs::of(&[("widget", 1)]),
                &|| alive.load(Ordering::SeqCst),
                &mut |_| {},
            );
            while alive.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            drop(lease);
        }));
        // One at a time, so the first is the holder.
        wait_for("lease or wait", 60, || {
            d.broker.has_lease(t) || d.broker.explain_task(t).is_some()
        });
    }
    assert_eq!(waiting_on(&d, ids[1]), "resource");
    alive.store(false, Ordering::SeqCst);
    for t in threads {
        t.join().unwrap();
    }
}

#[test]
fn a_task_behind_an_unlanded_after_blocker_only_waits_on_nothing() {
    let (_s, d) = started(0);
    let a = file_with(&d, "first", "x", true, vec![], None);
    let b = file_with(&d, "second", "x", true, vec![a], None);
    assert!(matches!(
        d.world().unwrap().tasks[&b].activity,
        Activity::Held(_)
    ));
    assert_eq!(waiting_on(&d, b), "");
}

#[test]
fn a_ready_queued_task_waits_on_nothing() {
    let (_s, d) = started(0);
    let a = file_with(&d, "ready", "x", true, vec![], None);
    assert_eq!(state_of(&d, a), State::Queued);
    assert_eq!(waiting_on(&d, a), "");
}

#[test]
fn a_task_waiting_for_its_start_time_waits_on_other() {
    let (_s, d) = started(0);
    let a = file_with(
        &d,
        "later",
        "x",
        true,
        vec![],
        Some(Timestamp(u64::MAX / 4)),
    );
    assert_eq!(waiting_on(&d, a), "other");
}

#[test]
fn a_task_waiting_for_the_owner_waits_on_nothing() {
    let (_s, d) = started(0);
    let a = file_with(&d, "asks", "x", false, vec![], None);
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
    d.emit(EventKind::QuestionAsked {
        task: a,
        question: "which way?".into(),
    })
    .unwrap();
    assert_ne!(state_of(&d, a), State::Landing);
    assert_eq!(waiting_on(&d, a), "");
}
