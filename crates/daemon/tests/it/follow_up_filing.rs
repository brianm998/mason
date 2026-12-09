// SPDX-License-Identifier: GPL-3.0-or-later

//! #2155: a task whose submission names a `follow_up` (a protected-file edit still to be made)
//! files one proposed task for the named project when it lands, linked to the task, and landing
//! it twice files one.

use crate::support::lw::*;
use crate::support::*;
use mason_core::*;
use mason_daemon::proposals;

fn task(w: &W) -> TaskId {
    let a =
        w.d.emit(EventKind::TaskFiled {
            project: w.d.project_id_by_name("scratch").unwrap(),
            title: "add a key".into(),
            body: "x".into(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: true,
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

fn write_change(w: &W, t: TaskId, v: serde_json::Value) {
    let dir = w.d.task_dir(t);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("change.json"), v.to_string()).unwrap();
}

#[test]
fn a_landed_follow_up_files_one_proposed_task_linked_to_it() {
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| String::new(),
        &[],
    );
    let t = task(&w);
    write_change(
        &w,
        t,
        serde_json::json!({"summary": "s", "head": "abc1234", "follow_up": {
            "project": "scratch", "file": ".mason/mason.toml",
            "change": "set fast_command on the unit suite"}}),
    );
    let filed = proposals::file_follow_up(&w.d, t).expect("filed");
    assert!(proposals::file_follow_up(&w.d, t).is_none(), "once only");
    let world = w.d.world().unwrap();
    let new = &world.tasks[&filed];
    assert_eq!(new.state, State::Proposed);
    assert!(new.body.contains(&format!("task #{}", t.0)), "{}", new.body);
    let rows = w.d.store.proposals_in("scratch").unwrap();
    let mine: Vec<_> = rows.iter().filter(|r| r.filed_by == Some(t.0)).collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].task, filed.0);
    assert_eq!(mine[0].status, "open");
}

#[test]
fn a_submission_without_a_follow_up_files_nothing() {
    let w = world_with(
        "mode = \"direct\"\nwindow = \"0s\"\n",
        &|_| String::new(),
        &[],
    );
    let t = task(&w);
    write_change(
        &w,
        t,
        serde_json::json!({"summary": "s", "head": "abc1234"}),
    );
    assert!(proposals::file_follow_up(&w.d, t).is_none());
}
