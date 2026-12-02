// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #1528: a canceled run's agent is stopped once, not started again, and its slot is freed.

use crate::support;
use mason_core::*;
use serde_json::json;
use support::*;

fn launches(log: &std::path::Path) -> usize {
    std::fs::read_to_string(log)
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[test]
fn a_canceled_task_starts_no_further_agent_and_frees_its_slot() {
    let log = std::env::temp_dir().join(format!("mason-1528-{}.launches", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let cmd = format!("echo x >> '{}'; sleep 300", log.display());
    let script = json!({"steps": {"explore": [explore_turn()], "develop": [[{"sh": cmd}]]}});
    let s = Scratch::new("test -f hello.txt", script);
    let d = s.start();
    let t = file_task(&d, "Cancel while the agent runs");
    wait_for("the develop agent to start", 180, || launches(&log) >= 1);
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    // The thread ends and its slot goes back: an event-driven wait, not a pause.
    wait_for("the canceled task's slot to be freed", 180, || {
        !d.broker.has_lease(t)
    });
    assert_eq!(launches(&log), 1, "the canceled run was started again");
}
