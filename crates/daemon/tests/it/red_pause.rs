// SPDX-License-Identifier: GPL-3.0-or-later

//! The red pause: while a project has a live red-fix task, nothing else of it is admitted, the
//! fix passes the holds that stop other work, and the pause ends with the fix or at its cap.
//! The tests read a private world built from tasks the daemon filed, with the states set by
//! hand, so the daemon's own loop cannot move them. The cap's clock is the `now` they pass.

use crate::support::*;
use mason_core::*;
use mason_daemon::{redfix, redlane, Daemon};
use mason_engine::World;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const H: u64 = 3_600_000;

fn started(extra: &str) -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", extra);
    let d = s.start_with(|c| c.reload_interval = Duration::from_secs(3600));
    let pid = *d.projects().keys().next().unwrap();
    (s, d, pid)
}

fn file(d: &Arc<Daemon>, pid: ProjectId, title: &str, body: &str, priority: Priority) -> Task {
    d.emit(EventKind::TaskFiled {
        project: pid,
        title: title.into(),
        body: body.into(),
        priority,
        trust: TrustSource::Owner,
        explored: false,
        proposed: true,
        blockers: vec![],
        not_before: None,
    })
    .unwrap();
    d.world()
        .unwrap()
        .tasks
        .values()
        .find(|t| t.title == title)
        .cloned()
        .unwrap()
}

fn fix(d: &Arc<Daemon>, pid: ProjectId, n: u32) -> Task {
    file(
        d,
        pid,
        &format!("fix {n}"),
        &format!("red\n{}\n", redfix::mark_line(&format!("sig{n}"))),
        Priority::Urgent,
    )
}

fn other(d: &Arc<Daemon>, pid: ProjectId, n: u32, priority: Priority) -> Task {
    file(d, pid, &format!("work {n}"), "", priority)
}

/// A world of these tasks, each put in `state` and given a settled activity by hand.
fn world_of(tasks: &[(&Task, State, Option<u64>)]) -> World {
    let mut w = World::new();
    for (t, state, started) in tasks {
        let mut t = (*t).clone();
        t.state = *state;
        t.activity = if *state == State::Queued {
            Activity::Waiting(WaitReason::Slot)
        } else {
            Activity::Running
        };
        t.paused = false;
        t.started_at = started.map(Timestamp);
        w.tasks.insert(t.id, t);
    }
    w
}

#[test]
fn a_task_is_held_while_a_red_fix_is_live_and_the_reason_names_the_fix() {
    let (_s, d, pid) = started("");
    let f = fix(&d, pid, 1);
    let t = other(&d, pid, 1, Priority::Normal);
    let w = world_of(&[
        (&f, State::Developing, Some(1_000)),
        (&t, State::Queued, None),
    ]);
    let now = 1_000 + H;
    let p = redlane::hold_for(&d, &w, &w.tasks[&t.id], now).expect("held");
    assert_eq!(p.fix, f.id);
    assert_eq!(p.since, 1_000);
    assert_eq!(p.lifts, 1_000 + 3 * H);
    let text = redlane::sentence(&p);
    assert!(
        text.contains(&format!("red pause for fix #{}", f.id.0)),
        "{text}"
    );
    assert!(
        text.contains("since") && text.contains("lifts by"),
        "{text}"
    );
    // The fix itself is not held.
    assert_eq!(redlane::hold_for(&d, &w, &w.tasks[&f.id], now), None);
}

#[test]
fn an_urgent_task_that_is_not_a_red_fix_is_held_too() {
    let (_s, d, pid) = started("");
    let f = fix(&d, pid, 1);
    let u = other(&d, pid, 1, Priority::Urgent);
    assert!(!redfix::is_red_fix(&u));
    let w = world_of(&[(&f, State::Testing, Some(5)), (&u, State::Queued, None)]);
    assert!(redlane::hold_for(&d, &w, &w.tasks[&u.id], 10).is_some());
}

#[test]
fn the_pause_lifts_when_the_fix_ends_fails_or_asks_the_owner() {
    let (_s, d, pid) = started("");
    let f = fix(&d, pid, 1);
    let t = other(&d, pid, 1, Priority::Normal);
    let held = |state: State, activity: Option<Activity>| {
        let mut w = world_of(&[(&f, state, Some(5)), (&t, State::Queued, None)]);
        if let Some(a) = activity {
            w.tasks.get_mut(&f.id).unwrap().activity = a;
        }
        redlane::hold_for(&d, &w, &w.tasks[&t.id], 10).is_some()
    };
    assert!(held(State::Queued, None));
    assert!(held(State::Landing, None));
    assert!(!held(State::Landed, None));
    assert!(!held(State::Failed, None));
    assert!(!held(State::Canceled, None));
    assert!(!held(State::NeedsAttention, None));
    assert!(!held(
        State::Developing,
        Some(Activity::Waiting(WaitReason::Owner))
    ));
    assert!(!held(
        State::Review,
        Some(Activity::Waiting(WaitReason::On(APPROVAL_WAIT.to_string())))
    ));
    assert!(!held(State::Developing, Some(Activity::Paused)));
    // Waiting for a runner is not waiting for the owner.
    assert!(held(
        State::Testing,
        Some(Activity::Waiting(WaitReason::On("compile slot".into())))
    ));
}

#[test]
fn the_pause_lifts_at_its_cap_and_the_owner_is_told_once() {
    let (_s, d, pid) = started("red_pause_max_s = 7200\n");
    let f = fix(&d, pid, 1);
    let t = other(&d, pid, 1, Priority::Normal);
    let w = world_of(&[
        (&f, State::Developing, Some(1_000)),
        (&t, State::Queued, None),
    ]);
    assert!(redlane::hold_for(&d, &w, &w.tasks[&t.id], 1_000 + 2 * H - 1).is_some());
    assert!(redlane::alerts(&d, &w, 1_000 + 2 * H - 1).is_empty());
    assert_eq!(
        redlane::hold_for(&d, &w, &w.tasks[&t.id], 1_000 + 2 * H),
        None
    );
    let a = redlane::alerts(&d, &w, 1_000 + 2 * H + 5);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(a[0].0, "red-pause-lifted:scratch");
    assert!(a[0].2.contains("red_pause_max_s"));
    assert!(a[0].2.contains("red_lane_max_s"));
    assert!(a[0].2.contains(&format!("#{}", f.id.0)), "{}", a[0].2);
}

#[test]
fn a_cap_of_zero_turns_the_pause_off() {
    let (_s, d, pid) = started("red_pause_max_s = 0\n");
    let f = fix(&d, pid, 1);
    let t = other(&d, pid, 1, Priority::Normal);
    let w = world_of(&[(&f, State::Developing, Some(1)), (&t, State::Queued, None)]);
    assert_eq!(redlane::hold_for(&d, &w, &w.tasks[&t.id], 2), None);
    assert!(redlane::alerts(&d, &w, 100 * H).is_empty());
}

#[test]
fn a_lane_limit_of_zero_turns_off_the_lane_and_not_the_pause() {
    let (_s, d, pid) = started("red_lane_max_s = 0\n");
    let f = fix(&d, pid, 1);
    let t = other(&d, pid, 1, Priority::Normal);
    let w = world_of(&[(&f, State::Landing, Some(1)), (&t, State::Queued, None)]);
    let cap = d.project(pid).unwrap().red_lane_max_s;
    assert!(!redlane::fix_holds_landing(
        &w,
        pid,
        cap,
        2,
        &[f.id],
        &|_| false
    ));
    assert_eq!(
        redlane::hold_for(&d, &w, &w.tasks[&t.id], 2).unwrap().fix,
        f.id
    );
}

#[test]
fn an_owner_action_task_and_a_started_task_are_not_held() {
    let (_s, d, pid) = started("");
    let f = fix(&d, pid, 1);
    let t = other(&d, pid, 1, Priority::Normal);
    let a = other(&d, pid, 2, Priority::Normal);
    let mut w = world_of(&[
        (&f, State::Developing, Some(5)),
        (&t, State::Developing, Some(2)),
        (&a, State::Queued, None),
    ]);
    w.owner_actions.insert(a.id, vec![]);
    assert_eq!(redlane::hold_for(&d, &w, &w.tasks[&t.id], 10), None);
    assert_eq!(redlane::hold_for(&d, &w, &w.tasks[&a.id], 10), None);
}

#[test]
fn another_project_is_not_paused() {
    let (_s, d, pid) = started("");
    let f = fix(&d, pid, 1);
    let mut t = other(&d, pid, 1, Priority::Normal);
    t.project = ProjectId(pid.0 + 99);
    let w = world_of(&[(&f, State::Developing, Some(5)), (&t, State::Queued, None)]);
    assert_eq!(redlane::pause_in(&w, t.project, 10_800, 10), None);
}

#[test]
fn a_red_fix_passes_the_in_flight_cap_the_flow_gate_and_the_check_hold() {
    let (_s, d, pid) =
        started("max_in_flight = 1\nred_pause_max_s = 0\n[flow]\nmax_waiting_downstream = 1\n");
    let busy = other(&d, pid, 1, Priority::Normal);
    let f = fix(&d, pid, 1);
    let urgent = other(&d, pid, 2, Priority::Normal);
    let w = world_of(&[
        (&busy, State::Developing, Some(1)),
        (&f, State::Queued, None),
        (&urgent, State::Queued, None),
    ]);
    assert!(d.in_flight_hold_for(&w, &w.tasks[&urgent.id]).is_some());
    assert_eq!(d.in_flight_hold_for(&w, &w.tasks[&f.id]), None);
    assert_eq!(d.check_hold(&w, &w.tasks[&f.id]), None);
    assert_eq!(d.flow_hold(&w, &w.tasks[&f.id]), None);
    assert_eq!(d.post_land_admission_hold(&w.tasks[&f.id]), None);
}

#[test]
fn a_red_fix_in_landing_holds_the_queue_only_while_it_can_move() {
    let (_s, d, pid) = started("");
    let f = fix(&d, pid, 1);
    let ids = [f.id];
    let never = |_: TaskId| false;
    let holds = |w: &World, cap: u64, now: u64, frozen: &dyn Fn(TaskId) -> bool| {
        redlane::fix_holds_landing(w, pid, cap, now, &ids, frozen)
    };
    let w = world_of(&[(&f, State::Landing, Some(5))]);
    assert!(holds(&w, 3 * 3600, 10, &never));
    // Held back by a freeze for another fix: it cannot form a batch, so it holds nothing.
    assert!(!holds(&w, 3 * 3600, 10, &|t| t == f.id));
    // Past the cap, or with the lane off.
    assert!(!holds(&w, 3600, 5 + 2 * H, &never));
    assert!(!holds(&w, 0, 10, &never));
    // Waiting for the owner's approval, or paused: it cannot move.
    for a in [
        Activity::Waiting(WaitReason::On(APPROVAL_WAIT.to_string())),
        Activity::Waiting(WaitReason::Owner),
        Activity::Paused,
    ] {
        let mut w = world_of(&[(&f, State::Landing, Some(5))]);
        w.tasks.get_mut(&f.id).unwrap().activity = a.clone();
        assert!(!holds(&w, 3 * 3600, 10, &never), "{a:?}");
    }
    // A task of another project in the list holds nothing here.
    let mut w = world_of(&[(&f, State::Landing, Some(5))]);
    w.tasks.get_mut(&f.id).unwrap().project = ProjectId(pid.0 + 1);
    assert!(!holds(&w, 3 * 3600, 10, &never));
}

/// A known-red ledger entry of the `cargo` suite that names `fix`.
fn known(d: &Arc<Daemon>, test: &str, error: &str, fix: TaskId) {
    let now = mason_daemon::daemon::now_ms();
    d.store
        .ledger_seen_red_with("cargo", test, "base", "abc", now, error, "scratch", now + H)
        .unwrap();
    d.store.ledger_set_fix("cargo", test, fix.0).unwrap();
}

#[test]
fn a_named_known_red_with_a_live_fix_does_not_pause_the_project() {
    let (_s, d, pid) = started("");
    let f = fix(&d, pid, 1);
    let t = other(&d, pid, 1, Priority::Normal);
    let w = world_of(&[(&f, State::Developing, Some(5)), (&t, State::Queued, None)]);
    known(&d, "a::b", "assertion failed: left == right", f.id);
    assert_eq!(redlane::hold_for(&d, &w, &w.tasks[&t.id], 10), None);
    assert!(redlane::view(&d, &w, 10).is_empty());
    let said = redlane::goes_on(&d, &w, pid, 10).expect("said");
    assert_eq!(
        said,
        format!("known red: a::b (fix #{}); other work goes on", f.id.0)
    );
    // A second name of the same fix with no recorded error holds again.
    known(&d, "c::d", "", f.id);
    assert!(redlane::hold_for(&d, &w, &w.tasks[&t.id], 10).is_some());
    assert_eq!(redlane::goes_on(&d, &w, pid, 10), None);
}

#[test]
fn a_build_red_still_pauses_the_project() {
    let (_s, d, pid) = started("");
    let f = fix(&d, pid, 1);
    let t = other(&d, pid, 1, Priority::Normal);
    let w = world_of(&[(&f, State::Developing, Some(5)), (&t, State::Queued, None)]);
    known(&d, "build", "error[E0061]: wrong arguments", f.id);
    assert!(redlane::hold_for(&d, &w, &w.tasks[&t.id], 10).is_some());
}
