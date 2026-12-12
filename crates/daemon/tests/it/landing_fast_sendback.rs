// SPDX-License-Identifier: GPL-3.0-or-later

//! A task landing sent back for a red resumes developing although its project is at its
//! `max_in_flight` (it is already in flight; the cap only holds queued tasks), and the reds the
//! landing round left for it are kept for its next test step until it is green again, lands or is
//! canceled. No timing assertions.

use crate::support::*;
use mason_core::*;
use mason_daemon::batch_jobs;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

fn file(d: &std::sync::Arc<mason_daemon::Daemon>, pid: ProjectId, n: u64) -> TaskId {
    let before: BTreeSet<TaskId> = d.world().unwrap().tasks.keys().copied().collect();
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: format!("task {n}"),
        body: String::new(),
        priority: Priority::Normal,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    *d.world()
        .unwrap()
        .tasks
        .keys()
        .find(|k| !before.contains(k))
        .unwrap()
}

#[test]
fn a_task_sent_back_by_landing_develops_at_the_cap_and_keeps_its_reds_for_the_next_test_step() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "max_in_flight = 1\n");
    let d = s.start();
    // No agent session is free, so nothing is admitted or started behind the test's back.
    d.broker.set_limit("llm:claude", 0).unwrap();
    let pid = *d.projects().keys().next().unwrap();

    let a = file(&d, pid, 1);
    d.emit(EventKind::Admitted {
        task: a,
        entry: Some(Entry {
            def: mason_definition::builtin::builtin().hash.clone(),
            step: "develop".into(),
            state: State::Developing,
            route: Route::Flag,
        }),
    })
    .unwrap();
    d.emit(EventKind::StepSucceeded {
        task: a,
        next: Some(Next {
            step: "land".into(),
            state: State::Landing,
        }),
    })
    .unwrap();
    let w = d.world().unwrap();
    assert_eq!(w.tasks[&a].state, State::Landing);
    // The landing queue takes no slot: the project has room for a second task.
    assert_eq!(d.in_flight_hold(&w, pid), None);
    let b = file(&d, pid, 2);

    // Landing blames A for a red: its reds are kept, and it goes back to develop.
    let failed: BTreeSet<String> = ["cargo".to_string(), "exit-scripts".to_string()].into();
    let failing: BTreeMap<String, Vec<String>> =
        [("cargo".to_string(), vec!["a::b::c".to_string()])].into();
    batch_jobs::record_landing_red(&d, a, &failed, &failing);
    d.emit(EventKind::SentBack {
        task: a,
        reason: "red in batch #7: cargo, exit-scripts".into(),
        to_step: "develop".into(),
    })
    .unwrap();

    let w = d.world().unwrap();
    // It develops again at once, though the project is now at its cap, and the cap holds the
    // task still queued, urgent or not.
    assert_eq!(w.tasks[&a].state, State::Developing);
    assert_eq!(w.tasks[&a].step, "develop");
    assert!(w.open_run(a).is_some(), "its develop step is open");
    assert_eq!(d.in_flight_hold(&w, pid), Some(1));
    assert_eq!(d.queued_wait_text(&w, &w.tasks[&a]), None, "not held");
    assert_eq!(w.tasks[&b].state, State::Queued);
    assert_ne!(d.next_admission(&w), Some(b), "the cap holds the new task");
    assert_eq!(
        d.queued_wait_text(&w, &w.tasks[&b]).as_deref(),
        Some("Held: at the in-flight cap (1)")
    );

    // The red set is there for the next test step: every failed suite, with the tests named.
    assert_eq!(
        d.store.task_step_reds(a.0).unwrap(),
        vec![
            ("cargo".to_string(), vec!["a::b::c".to_string()]),
            ("exit-scripts".to_string(), vec![]),
        ]
    );
    assert!(d.store.task_step_reds(b.0).unwrap().is_empty());

    // A canceled task's reds go with it.
    d.emit(EventKind::Canceled {
        task: a,
        delete_branch: true,
    })
    .unwrap();
    mason_daemon::jobs::cleanup(&d, a, true);
    assert!(d.store.task_step_reds(a.0).unwrap().is_empty());
}
