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

#[test]
fn a_monitors_priority_command_changes_a_waiting_task_and_is_refused_for_a_canceled_one() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let t = file_task(&d, "x");
    let send = |priority: &str| {
        let cmd = mason_protocol::Command {
            id: priority.into(),
            actor: d.cfg.owner_names[0].clone(),
            body: Some(mason_protocol::command::Body::SetTaskPriority(
                mason_protocol::SetTaskPriority {
                    task: t.0,
                    priority: priority.into(),
                },
            )),
            ..Default::default()
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(mason_daemon::ws::run_command(&d, cmd))
    };
    let r = send("urgent");
    assert!(r.ok, "{}", r.error);
    assert_eq!(task_of(&d, t).priority, Priority::Urgent);
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    let r = send("low");
    assert!(!r.ok);
    assert!(r.error.contains("is over"), "{}", r.error);
    assert_eq!(task_of(&d, t).priority, Priority::Urgent);
}
