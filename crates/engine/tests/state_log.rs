// SPDX-License-Identifier: GPL-3.0-or-later
//! `Task::state_log`: every state a task entered, oldest first, derived on replay.
mod common;
use common::*;
use mason_core::*;
use mason_engine::{reduce_in_place, world_clones, World};
use EventKind as E;

/// `world_clones` counts for the whole process: tests that clone a world take this lock.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn marks(s: &World, t: TaskId) -> Vec<(State, u64)> {
    s.tasks[&t]
        .state_log
        .iter()
        .map(|m| (m.state, m.at.0))
        .collect()
}

fn succeed(task: TaskId) -> E {
    E::StepSucceeded { task, next: None }
}

/// The events of one task's life: send-back included, landing at the end.
fn life() -> Vec<Event> {
    let task = TaskId(0);
    let at = |t: u64, kind: E| Event {
        at: Timestamp(t),
        kind,
    };
    vec![
        at(
            1,
            E::ProjectRegistered {
                project: P,
                name: "p".into(),
            },
        ),
        at(
            10,
            E::TaskFiled {
                project: P,
                title: "t".into(),
                body: String::new(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: false,
                proposed: false,
                blockers: vec![],
                not_before: None,
            },
        ),
        at(20, E::Admitted { task, entry: None }),
        at(30, succeed(task)),
        // A second step of the same category: a new attempt, not a new state.
        at(
            35,
            E::StepSucceeded {
                task,
                next: Some(Next {
                    step: "develop2".into(),
                    state: State::Developing,
                }),
            },
        ),
        at(40, succeed(task)),
        at(
            50,
            E::SentBack {
                task,
                reason: "red".into(),
                to_step: String::new(),
            },
        ),
        at(60, succeed(task)),
        at(70, succeed(task)),
        at(80, succeed(task)),
        at(90, succeed(task)),
    ]
}

#[test]
fn the_log_has_every_state_at_the_time_it_was_entered() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut w = World::new();
    for e in life() {
        reduce_in_place(&mut w, &e).unwrap();
    }
    let t = TaskId(0);
    assert_eq!(
        marks(&w, t),
        vec![
            (State::Queued, 10),
            (State::Exploring, 20),
            (State::Developing, 30),
            (State::Testing, 40),
            (State::Developing, 50),
            (State::Testing, 60),
            (State::Review, 70),
            (State::Landing, 80),
            (State::Landed, 90),
        ],
        "a retry within Developing at 35 adds no mark"
    );
    assert_eq!(w.tasks[&t].state_entered_at.0, 90);
}

#[test]
fn a_proposed_task_starts_with_a_proposed_mark() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = Sim::new();
    let t = s.file(false, true);
    let at = s.w.tasks[&t].enqueued_at.0;
    assert_eq!(marks(&s.w, t), vec![(State::Proposed, at)]);
}

#[test]
fn replaying_the_same_events_gives_the_same_log_without_copying_the_world() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let before = world_clones();
    let mut a = World::new();
    let mut b = World::new();
    for e in life() {
        reduce_in_place(&mut a, &e).unwrap();
        reduce_in_place(&mut b, &e).unwrap();
    }
    assert_eq!(marks(&a, TaskId(0)), marks(&b, TaskId(0)));
    assert_eq!(a, b);
    assert_eq!(world_clones(), before, "replay copied the world");
}
