// SPDX-License-Identifier: GPL-3.0-or-later
//! The narrowed `World::refresh` equals the walk over every task. A debug build
//! asserts that inside every reduce (so this test, and every other test of the
//! engine, fails on a difference); `Sim` also checks every task's activity
//! against `derive_activity` after each event.
mod common;
use common::*;
use mason_core::owner_action::{ActionItem, ActionScope};
use mason_core::*;
use mason_engine::activity_checks;
use proptest::prelude::*;
use EventKind as E;

#[derive(Clone, Debug)]
enum Op {
    File { blockers: Vec<u8>, nb: Option<u8> },
    OwnerAction { blockers: Vec<u8> },
    Admit(u8),
    Succeed(u8),
    Cancel(u8),
    Pause(u8),
    Resume(u8),
    Wait(u8),
    WaitEnd(u8),
    Split(u8),
    AddBlocker(u8, u8),
    Tick(u8),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (
            prop::collection::vec(any::<u8>(), 0..3),
            prop::option::of(any::<u8>())
        )
            .prop_map(|(blockers, nb)| Op::File { blockers, nb }),
        prop::collection::vec(any::<u8>(), 0..2).prop_map(|blockers| Op::OwnerAction { blockers }),
        any::<u8>().prop_map(Op::Admit),
        any::<u8>().prop_map(Op::Succeed),
        any::<u8>().prop_map(Op::Succeed),
        any::<u8>().prop_map(Op::Cancel),
        any::<u8>().prop_map(Op::Pause),
        any::<u8>().prop_map(Op::Resume),
        any::<u8>().prop_map(Op::Wait),
        any::<u8>().prop_map(Op::WaitEnd),
        any::<u8>().prop_map(Op::Split),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Op::AddBlocker(a, b)),
        any::<u8>().prop_map(Op::Tick),
    ]
}

fn pick(s: &Sim, i: u8) -> Option<TaskId> {
    let ids: Vec<TaskId> = s.w.tasks.keys().copied().collect();
    if ids.is_empty() {
        None
    } else {
        Some(ids[i as usize % ids.len()])
    }
}

fn pick_all(s: &Sim, v: &[u8]) -> Vec<TaskId> {
    let mut out: Vec<TaskId> = v.iter().filter_map(|i| pick(s, *i)).collect();
    out.sort();
    out.dedup();
    out
}

fn apply(s: &mut Sim, op: &Op) {
    let _ = match op {
        Op::File { blockers, nb } => {
            let blockers = pick_all(s, blockers);
            let not_before = nb.map(|n| Timestamp(s.t + 1 + u64::from(n % 20)));
            s.try_ev(E::TaskFiled {
                project: P,
                title: "t".into(),
                body: String::new(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: false,
                proposed: false,
                blockers,
                not_before,
            })
        }
        Op::OwnerAction { blockers } => {
            let blockers = pick_all(s, blockers);
            s.try_ev(E::OwnerActionFiled {
                project: P,
                title: "x".into(),
                checklist: vec![ActionItem {
                    name: "A".into(),
                    scope: ActionScope::Repo,
                    how: "do".into(),
                    encode: String::new(),
                    verify: String::new(),
                    blocks: vec![],
                }],
                blockers,
                body: String::new(),
            })
        }
        Op::Admit(i) => match pick(s, *i) {
            Some(task) => s.try_ev(E::Admitted { task, entry: None }),
            None => return,
        },
        Op::Succeed(i) => match pick(s, *i) {
            Some(task) => s.try_ev(E::StepSucceeded { task, next: None }),
            None => return,
        },
        Op::Cancel(i) => match pick(s, *i) {
            Some(task) => s.try_ev(E::Canceled {
                task,
                delete_branch: false,
            }),
            None => return,
        },
        Op::Pause(i) => match pick(s, *i) {
            Some(task) => s.try_ev(E::Paused { task }),
            None => return,
        },
        Op::Resume(i) => match pick(s, *i) {
            Some(task) => s.try_ev(E::Resumed { task }),
            None => return,
        },
        Op::Wait(i) => match pick(s, *i) {
            Some(task) => s.try_ev(E::WaitStarted {
                task,
                on: "ci".into(),
                class: None,
            }),
            None => return,
        },
        Op::WaitEnd(i) => match pick(s, *i) {
            Some(task) => s.try_ev(E::WaitEnded { task }),
            None => return,
        },
        Op::Split(i) => match pick(s, *i) {
            Some(parent) => s.try_ev(E::TaskSplit {
                parent,
                parts: vec![
                    SplitPart {
                        title: "a".into(),
                        body: String::new(),
                        priority: Priority::Normal,
                        after: vec![],
                    },
                    SplitPart {
                        title: "b".into(),
                        body: String::new(),
                        priority: Priority::Normal,
                        after: vec![0],
                    },
                ],
            }),
            None => return,
        },
        Op::AddBlocker(a, b) => match (pick(s, *a), pick(s, *b)) {
            (Some(task), Some(blocker)) => s.try_ev(E::BlockerAdded { task, blocker }),
            _ => return,
        },
        // Time passes: a later event, so not-before times are crossed.
        Op::Tick(n) => {
            let at = s.t + 1 + u64::from(*n % 30);
            s.try_at(
                at,
                E::ProjectRenamed {
                    project: P,
                    name: "p".into(),
                },
            )
        }
    };
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn narrowed_refresh_equals_the_full_walk(ops in prop::collection::vec(op(), 1..80)) {
        // Every reduce asserts narrowed == full walk in a debug build; a
        // difference panics here. Sim checks the invariants after each event.
        let mut s = Sim::new();
        for o in &ops {
            apply(&mut s, o);
        }
        s.w.check_invariants().unwrap();
    }
}

#[test]
fn a_crossed_not_before_and_a_landed_blocker_wake_the_right_tasks() {
    let mut s = Sim::new();
    let a = s.file(false, false);
    let b = s.file_with(false, false, vec![a], None);
    let later = s.t + 10;
    let c = s.file_with(false, false, vec![], Some(Timestamp(later)));
    assert_eq!(
        s.activity(c),
        Activity::Waiting(WaitReason::NotBefore(Timestamp(later)))
    );
    assert!(matches!(s.activity(b), Activity::Held(_)));
    // Time passes with no event about `c`.
    s.try_at(
        later + 1,
        E::ProjectRenamed {
            project: P,
            name: "q".into(),
        },
    )
    .unwrap();
    assert_eq!(s.activity(c), Activity::Waiting(WaitReason::Slot));
    // Landing `a` releases `b`, though the event is about `a`.
    s.ok(E::Admitted {
        task: a,
        entry: None,
    });
    for _ in 0..4 {
        let _ = s.try_ev(E::StepSucceeded {
            task: a,
            next: None,
        });
    }
    if s.state(a) == State::Landed {
        assert_eq!(s.activity(b), Activity::Waiting(WaitReason::Slot));
        assert!(s.w.tasks[&b].blockers.is_empty());
    }
}

#[test]
fn an_event_recomputes_far_fewer_tasks_than_exist() {
    let mut s = Sim::new();
    for _ in 0..200 {
        s.file(false, false);
    }
    let t = s.file(false, false);
    let before = activity_checks();
    s.ok(E::Paused { task: t });
    let n = activity_checks() - before;
    assert!(n < 10, "recomputed {n} tasks for one event");
}
