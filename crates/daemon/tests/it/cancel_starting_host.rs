// SPDX-License-Identifier: GPL-3.0-or-later

//! A canceled task's agent is stopped even when its host was still starting at the cancel.
//!
//! The daemon stops a canceled task's hosts once, at the event, and acts only on the hosts the
//! registry lists then. A host is listed once its `host.kv` is written, which comes after its
//! child is started: a cancel in that window found no host, nothing stopped the agent, and the
//! job ran on until the agent ended by itself. The window is made here by moving `host.kv` away
//! while the cancel is recorded and back after.

use crate::support;
use mason_core::*;
use mason_step_host::registry::{HostState, Registry};
use serde_json::json;
use support::*;

#[test]
fn a_host_not_yet_listed_at_the_cancel_is_stopped_when_it_is() {
    let develop = json!([{"sh": TASK_SCRIPT_COMMIT}, {"sleep_ms": 600000}]);
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop]}}),
    );
    s.write_project("scratch", "true", "");
    let d = s.start();
    let t = file_task(&d, "Long running");
    wait_state(&d, t, State::Developing, 60);
    let p = d.project(d.world().unwrap().tasks[&t].project).unwrap();
    wait_for("the agent to commit", 30, || {
        mason_landing::git::commits_ahead(&s.repo, "origin/main", &p.branch(t.0)).unwrap_or(0) >= 1
    });
    let prefix = format!("t{}r", t.0);
    let hosts = Registry::new(d.cfg.hosts_dir());
    wait_for("the agent's host to be listed", 30, || {
        hosts
            .scan_where(|n| n.starts_with(&prefix))
            .unwrap()
            .iter()
            .any(|h| h.state == HostState::Running)
    });
    let dir = d.cfg.hosts_dir();
    let mine: Vec<_> = hosts
        .scan_where(|n| n.starts_with(&prefix))
        .unwrap()
        .into_iter()
        .filter(|h| h.state == HostState::Running)
        .map(|h| h.info.dir)
        .collect();
    assert_eq!(mine.len(), 1, "one running host in {}", dir.display());
    let (kv, away) = (mine[0].join("host.kv"), mine[0].join("host.kv.away"));

    // The host runs, as a starting one does, but is not listed.
    std::fs::rename(&kv, &away).unwrap();
    assert!(
        hosts
            .scan_where(|n| n.starts_with(&prefix))
            .unwrap()
            .iter()
            .all(|h| h.state != HostState::Running),
        "a host without host.kv is not listed"
    );
    d.emit(EventKind::Canceled {
        task: t,
        delete_branch: false,
    })
    .unwrap();
    // Listed now.
    std::fs::rename(&away, &kv).unwrap();

    wait_for("the canceled task's job to end", 60, || d.job_count() == 0);
    assert!(
        hosts
            .scan_where(|n| n.starts_with(&prefix))
            .unwrap()
            .iter()
            .all(|h| h.state != HostState::Running),
        "no host of the canceled task still runs"
    );
}
