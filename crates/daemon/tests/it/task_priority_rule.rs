// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2585: the daemon refuses a priority change for a canceled task, accepts it for a waiting
//! one, and sends `can_set_priority` with the task view by the same rule.

use crate::support::*;
use mason_core::*;
use mason_daemon::owneraction;
use serde_json::json;

#[test]
fn can_set_priority_follows_the_rule_the_daemon_applies() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    let pid = d.project_id_by_name("scratch").unwrap();
    let list = owneraction::parse_checklist(&json!([
        {"name": "One", "scope": "manual", "how": "do one"}
    ]))
    .unwrap();
    let t = owneraction::file(&d, pid, "a task", "Why.", list, vec![]).unwrap();
    let can = |d: &std::sync::Arc<mason_daemon::Daemon>| {
        let w = d.world().unwrap();
        mason_daemon::views::Ctx::new(d, &w)
            .task_detail(t.0)
            .expect("task detail")
            .can_set_priority
    };
    // Waiting (queued): the control is offered.
    assert!(!d.world().unwrap().tasks[&t].state.is_terminal());
    assert!(can(&d));
    // Canceled: it waits for nothing, so none.
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    assert_eq!(d.world().unwrap().tasks[&t].state, State::Canceled);
    assert!(!can(&d));
}
