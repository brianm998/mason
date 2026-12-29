// SPDX-License-Identifier: GPL-3.0-or-later

//! Move the nightly clock and replay step events without dispatching workers.

use crate::release_auto::{HOUR, MIN, T};
use crate::release_night::{rig, ticket};
use crate::support::{file_task, release_fake::Scenario};
use mason_core::*;
use mason_daemon::config::ReleaseWindowMode::On;

fn event(t: &T, at: u64, kind: EventKind) {
    t.w.d
        .store
        .append(Event {
            at: Timestamp(at),
            kind,
        })
        .unwrap();
}

fn enter(t: &T, state: State, at: u64) -> TaskId {
    let d = &t.w.d;
    let task = file_task(d, &format!("ticket in {state:?} at {at}"));
    let pid = d.project_id_by_name("scratch").unwrap();
    event(
        t,
        at,
        EventKind::Admitted {
            task,
            entry: Some(Entry {
                def: d.current_def(pid).hash.clone(),
                step: format!("{state:?}").to_lowercase(),
                state,
                route: Route::Explore,
            }),
        },
    );
    task
}

fn advance(t: &T, task: TaskId, at: u64) {
    event(t, at, EventKind::StepSucceeded { task, next: None });
}

fn history(t: &T, count: u64) {
    for i in 0..count {
        let at = t.t0 + i * 20 * MIN;
        let task = enter(t, State::Testing, at);
        advance(t, task, at + 5 * MIN);
        advance(t, task, at + 10 * MIN);
        advance(t, task, at + 15 * MIN);
    }
}

fn starts(t: &T, now: u64) {
    t.fake.script(Scenario::Ready);
    let line = t.night_tick(now);
    assert!(line.contains("build 1"), "{line}");
    t.until(1, ReleaseOutcome::Ready);
}

#[test]
fn a_batch_about_to_land_holds_the_release_until_it_lands() {
    let t = rig(On);
    let s = &t.w.d.store;
    let old = s.add_batch("scratch", "1", t.t0).unwrap();
    s.add_batch_step(old, "promoting", 1, t.t0).unwrap();
    s.end_batch_step(old, "done", t.t0 + 10 * MIN).unwrap();
    s.set_batch(old, "landed", "1", "", "", "", true, t.t0 + 10 * MIN)
        .unwrap();

    let now = t.t0 + 90 * MIN;
    let task = enter(&t, State::Landing, now);
    let id = task.0.to_string();
    let live = s.add_batch("scratch", &id, now).unwrap();
    s.add_batch_step(live, "ci", 1, now).unwrap();
    let line = t.night_tick(now);
    assert!(
        line.contains(&format!(
            "waits for #{id}, expected about 01:40; starts by 04:00 at the latest"
        )),
        "{line}"
    );
    assert!(t.records().is_empty());
    let landed = now + 8 * MIN;
    s.set_batch(live, "landed", &id, "", "", "", true, landed)
        .unwrap();
    advance(&t, task, landed);
    ticket(&t, task.0 + 100);
    starts(&t, landed);
}

#[test]
fn a_steady_stream_of_landings_ends_at_the_last_safe_start() {
    let t = rig(On);
    history(&t, 5);
    let now = t.t0 + 3 * HOUR + 30 * MIN;
    let first = enter(&t, State::Review, now);
    let next = enter(&t, State::Testing, now);
    let line = t.night_tick(now + 2 * MIN);
    assert!(
        line.contains(&format!("waits for #{}, expected about 03:40", first.0)),
        "{line}"
    );
    advance(&t, first, now + 5 * MIN);
    advance(&t, first, now + 10 * MIN);
    let line = t.night_tick(now + 10 * MIN);
    assert!(
        line.contains(&format!("waits for #{}, expected about 03:45", next.0)),
        "{line}"
    );
    let line = t.night_tick(now + 29 * MIN);
    assert!(line.contains("expected about 03:59"), "{line}");
    assert!(t.records().is_empty());
    starts(&t, now + 30 * MIN);
}

#[test]
fn a_developing_or_held_task_holds_nothing() {
    let t = rig(On);
    history(&t, 5);
    let now = t.t0 + 2 * HOUR;
    enter(&t, State::Developing, now);
    let held = enter(&t, State::Review, now);
    t.w.d
        .store
        .set_task_override(held.0, "landing_hold", "waiting", "owner", now)
        .unwrap();
    starts(&t, now);
}

#[test]
fn no_history_means_no_wait() {
    let t = rig(On);
    history(&t, 4);
    let now = t.t0 + 2 * HOUR;
    enter(&t, State::Testing, now);
    enter(&t, State::Review, now);
    starts(&t, now);
}
