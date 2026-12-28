// SPDX-License-Identifier: GPL-3.0-or-later

//! Which queued task takes a slot that opens under `max_in_flight`: priority first, then the
//! number of queued tasks waiting on it, then age. The daemon's own loop runs alongside, so the
//! test asks `next_admission` about a copy of the world whose states it sets itself.

use crate::support::*;
use mason_core::*;
use mason_daemon::Daemon;
use mason_engine::World;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn file(d: &Arc<Daemon>, pid: ProjectId, n: &str, priority: Priority, after: &[TaskId]) -> TaskId {
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: format!("task {n}"),
        body: String::new(),
        priority,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: after.to_vec(),
        not_before: None,
    })
    .unwrap();
    *d.world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title == format!("task {n}"))
        .map(|t| &t.id)
        .unwrap()
}

/// `t` queued and waiting for a slot (or, with blockers, for them), filed at minute `min`.
fn queue(w: &mut World, t: TaskId, min: u64) {
    let x = w.tasks.get_mut(&t).unwrap();
    x.state = State::Queued;
    x.started_at = None;
    x.enqueued_at = Timestamp(1_000_000 + min * 60_000);
    x.activity = if x.blockers.is_empty() {
        Activity::Waiting(WaitReason::Slot)
    } else {
        Activity::Waiting(WaitReason::On("blockers".into()))
    };
}

fn set_state(w: &mut World, t: TaskId, s: State) {
    let x = w.tasks.get_mut(&t).unwrap();
    x.state = s;
    x.activity = Activity::Running;
}

#[test]
fn a_freed_slot_goes_by_priority_then_dependents_then_age() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "max_in_flight = 1\n");
    let d = s.start_with(|c| c.reload_interval = Duration::from_secs(3600));
    let pid = *d.projects().keys().next().unwrap();
    let running = file(&d, pid, "running", Priority::Normal, &[]);
    let oldest = file(&d, pid, "oldest", Priority::Normal, &[]);
    let one = file(&d, pid, "one waits", Priority::Normal, &[]);
    let two = file(&d, pid, "two wait", Priority::Normal, &[]);
    let younger = file(&d, pid, "younger", Priority::Normal, &[]);
    let urgent = file(&d, pid, "urgent", Priority::Urgent, &[]);
    let deps = [
        file(&d, pid, "on one", Priority::Normal, &[one]),
        file(&d, pid, "on two a", Priority::Normal, &[two]),
        file(&d, pid, "on two b", Priority::Normal, &[two]),
    ];

    let mut w = (*d.world().unwrap()).clone();
    set_state(&mut w, running, State::Exploring);
    // The newest filings come first in time where the order must not follow it.
    for (t, min) in [
        (oldest, 0),
        (younger, 5),
        (one, 20),
        (two, 40),
        (urgent, 60),
    ] {
        queue(&mut w, t, min);
    }
    for t in deps {
        queue(&mut w, t, 70);
    }
    assert_eq!(d.in_flight_hold(&w, pid), Some(1));
    assert_eq!(
        d.next_admission(&w),
        None,
        "the cap holds every queued task"
    );

    // The slot opens; each winner then takes it and lands in turn. The tasks that wait on
    // others keep waiting (their activity is left as it was), so they are never picked.
    set_state(&mut w, running, State::Landed);
    let mut got = vec![];
    while let Some(next) = d.next_admission(&w) {
        assert!(got.len() < 10, "admission keeps picking: {got:?}");
        got.push(next);
        set_state(&mut w, next, State::Landed);
    }
    assert_eq!(
        got,
        [urgent, two, one, oldest, younger],
        "urgent, then most dependents, then oldest"
    );
}
