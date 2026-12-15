// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2414: an agent's filing takes the lowest trust in its ancestry. A filing from an
//! `Outside` task, or from a task filed under one, is `Outside`, proposed and recorded with
//! source `outside`, however it is marked and whatever `[proposals]` says. Nothing here asserts
//! on timing.

use crate::support::*;
use mason_core::*;
use mason_daemon::proposals::{self, Filing};
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;

fn world(extra: &str) -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn filing(from: TaskId, project: ProjectId, title: &str) -> Filing {
    Filing {
        from_task: Some(from),
        project,
        title: title.into(),
        body: format!("{title}: a distinct problem body for this test."),
        evidence: "src/lib.rs:12 shows the problem".into(),
        blocks_task: true,
        explored: false,
        estimate: None,
        lookback: None,
    }
}

fn outside_parent(d: &Arc<Daemon>) -> TaskId {
    file_task_as(
        d,
        "Reporter's issue",
        "Text from outside.",
        true,
        TrustSource::Outside,
        false,
    )
}

fn assert_outside_proposed(d: &Arc<Daemon>, t: TaskId, parent: TaskId) {
    let task = task_of(d, t);
    assert_eq!(task.trust, TrustSource::Outside);
    assert_eq!(task.state, State::Proposed);
    assert!(steps_run(d, t).is_empty());
    let row = d.store.proposal(t.0).unwrap().unwrap();
    assert_eq!(row.source, "outside");
    assert!(
        row.decided_by
            .contains(&format!("inherited outside trust from #{}", parent.0)),
        "{}",
        row.decided_by
    );
}

#[test]
fn a_blocking_filing_from_an_outside_task_is_outside_and_proposed() {
    let (_s, d, pid) = world("");
    let parent = outside_parent(&d);
    let a = proposals::file(&d, &filing(parent, pid, "Alpha problem in the parser")).unwrap();
    assert!(a.proposed);
    assert_outside_proposed(&d, a.task, parent);
    // Approving it, its agent's filing is outside and proposed too.
    d.emit(EventKind::Approved { task: a.task }).unwrap();
    let b = proposals::file(&d, &filing(a.task, pid, "Beta flaw in the scheduler")).unwrap();
    assert!(b.proposed);
    assert_outside_proposed(&d, b.task, a.task);
}

#[test]
fn an_owner_agent_filing_follows_the_policy() {
    let (_s, d, pid) = world("");
    let parent = file_task_as(
        &d,
        "Agent task",
        "Own text.",
        true,
        TrustSource::OwnerAgent,
        false,
    );
    let a = proposals::file(&d, &filing(parent, pid, "Gamma problem in the parser")).unwrap();
    assert!(!a.proposed);
    assert_eq!(task_of(&d, a.task).trust, TrustSource::OwnerAgent);
    assert_eq!(d.store.proposal(a.task.0).unwrap().unwrap().source, "agent");
}

#[test]
fn a_policy_that_queues_outside_work_does_not_queue_inherited_outside_trust() {
    let (_s, d, pid) =
        world("[proposals]\noutside_blocks = \"queued\"\noutside_normal = \"queued\"\n");
    let parent = outside_parent(&d);
    let a = proposals::file(&d, &filing(parent, pid, "Delta problem in the parser")).unwrap();
    assert!(a.proposed);
    assert_outside_proposed(&d, a.task, parent);
}
