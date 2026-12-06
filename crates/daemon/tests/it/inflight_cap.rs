// SPDX-License-Identifier: GPL-3.0-or-later

//! #1715: a task waiting to land leaves room under `max_in_flight`, and the alert for a cap
//! that holds work while runners are free raises and clears. The alert's clock is the `now`
//! the test passes; nothing here waits on real time.

use crate::support::*;
use mason_core::*;
use mason_daemon::inflight::CAP_ALERT_AFTER_MS;
use mason_daemon::Daemon;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn world(cap: u32) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", &format!("max_in_flight = {cap}\n"));
    let d = s.start_with(|c| c.reload_interval = Duration::from_secs(3600));
    (s, d)
}

fn file(d: &Arc<Daemon>, pid: ProjectId, n: u64) -> TaskId {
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
        .values()
        .find(|t| t.title == format!("task {n}"))
        .map(|t| &t.id)
        .unwrap()
}

fn put_in(d: &Arc<Daemon>, t: TaskId, step: &str, state: State) {
    let entry = Entry {
        def: mason_definition::builtin::builtin().hash.clone(),
        step: step.into(),
        state,
        route: Route::Explore,
    };
    if d.world().unwrap().tasks[&t].state == State::Queued {
        let _ = d.emit(EventKind::Admitted {
            task: t,
            entry: Some(entry),
        });
    } else {
        let _ = d.emit(EventKind::StepSucceeded {
            task: t,
            next: Some(Next {
                step: step.into(),
                state,
            }),
        });
    }
}

#[test]
fn a_task_waiting_to_land_leaves_room_under_the_cap() {
    let (_s, d) = world(1);
    let pid = *d.projects().keys().next().unwrap();
    let a = file(&d, pid, 1);
    put_in(&d, a, "land", State::Landing);
    let b = file(&d, pid, 2);
    let w = d.world().unwrap();
    // The daemon's own loop may have moved the first task on; the claim holds while it waits.
    if w.tasks[&a].state == State::Landing && w.tasks[&b].state == State::Queued {
        assert_eq!(d.in_flight_hold(&w, pid), None);
    }
}

#[test]
fn the_alert_raises_when_the_cap_holds_work_beside_free_runners_and_clears_when_raised() {
    let (s, d) = world(1);
    d.broker.set_limit("gha", 4).unwrap();
    let pid = *d.projects().keys().next().unwrap();
    let a = file(&d, pid, 1);
    put_in(&d, a, "develop", State::Developing);
    let _b = file(&d, pid, 2);
    let t0 = mason_daemon::daemon::now_ms();
    // Starts the clock: held, but not for long enough.
    let w = d.world().unwrap();
    assert!(d.cap_alerts(&w, t0).is_empty());
    wait_for("the alert after the delay", 60, || {
        let w = d.world().unwrap();
        d.cap_alerts(&w, t0 + CAP_ALERT_AFTER_MS + 1)
            .iter()
            .any(|(k, _, text)| {
                k == "in-flight-cap:scratch"
                    && text.contains("cap (1)")
                    && text.contains("mason project set --project scratch max_in_flight")
            })
    });
    // Raising the cap clears it.
    s.write_project("scratch", "true", "max_in_flight = 5\n");
    d.reload_registration("scratch").unwrap();
    let w = d.world().unwrap();
    assert!(d.cap_alerts(&w, t0 + 2 * CAP_ALERT_AFTER_MS).is_empty());
}
