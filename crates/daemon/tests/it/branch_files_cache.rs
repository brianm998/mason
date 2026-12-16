// SPDX-License-Identifier: GPL-3.0-or-later

//! A branch's file list is kept by the branch's and the base's head commits (#2600): building
//! the same view again starts no `git diff`, and a push to one branch reads only that branch.
//! Spawns are counted per call site (`mason_landing::git::spawns_per_minute`), never timed.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use support::*;

fn hold_spawns() -> usize {
    mason_landing::git::spawns_per_minute()
        .into_iter()
        .filter(|(at, _)| at.contains("file_hold.rs"))
        .map(|(_, n)| n)
        .sum()
}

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

fn in_landing(s: &Scratch, d: &Arc<Daemon>, name: &str) -> TaskId {
    let a = file(d, name, "", false);
    let branch = format!("mason/scratch/t{}", a.0);
    sh(&s.repo, &["checkout", "-q", "-b", &branch, "origin/main"]);
    std::fs::create_dir_all(s.repo.join("src")).unwrap();
    std::fs::write(s.repo.join("src/shared.rs"), format!("// {name}\n")).unwrap();
    sh(&s.repo, &["add", "-A"]);
    sh(&s.repo, &["commit", "-q", "-m", name]);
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
    a
}

fn view(d: &Arc<Daemon>) {
    let w = d.world().unwrap();
    let _ =
        mason_daemon::task_graph_view::task_graph(&mason_daemon::views::Ctx::new(d, &w), "scratch");
}

#[test]
fn a_second_view_reads_no_branch_and_a_push_reads_only_its_branch() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "hold_back_secs = 7200");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    mason_daemon::attention::pause(&d, "", "landing", "test", 3600).unwrap();
    let a1 = in_landing(&s, &d, "first");
    let _a2 = in_landing(&s, &d, "second");
    for i in 0..3 {
        file(
            &d,
            &format!("queued {i}"),
            "**Change**\nEdit `src/shared.rs`.\n",
            true,
        );
    }
    view(&d);
    let first = hold_spawns();
    assert!(first >= 2, "both branches were read: {first}");
    view(&d);
    assert_eq!(hold_spawns(), first, "nothing moved: no git");
    let branch = format!("mason/scratch/t{}", a1.0);
    sh(&s.repo, &["checkout", "-q", &branch]);
    std::fs::write(s.repo.join("src/more.rs"), "x\n").unwrap();
    sh(&s.repo, &["add", "-A"]);
    sh(&s.repo, &["commit", "-q", "-m", "more"]);
    sh(&s.repo, &["checkout", "-q", "owner-work"]);
    view(&d);
    assert_eq!(hold_spawns(), first + 1, "only the pushed branch was read");
}

#[test]
fn a_shared_in_flight_lookup_gives_the_answer_of_asking_each_task_alone() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "hold_back_secs = 7200");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    mason_daemon::attention::pause(&d, "", "landing", "test", 3600).unwrap();
    let held_by = in_landing(&s, &d, "first");
    let naming = file(&d, "names it", "**Change**\nEdit `src/shared.rs`.\n", true);
    let other = file(
        &d,
        "names another",
        "**Change**\nEdit `src/other.rs`.\n",
        true,
    );
    let w = d.world().unwrap();
    let cache = mason_daemon::file_hold::InFlightCache::default();
    for id in [naming, other] {
        let t = &w.tasks[&id];
        assert_eq!(d.file_hold_with(&w, t, &cache), d.file_hold(&w, t));
    }
    assert_eq!(
        d.file_hold_with(&w, &w.tasks[&naming], &cache).map(|h| h.0),
        Some(held_by)
    );
    assert!(d.file_hold_with(&w, &w.tasks[&other], &cache).is_none());
}
