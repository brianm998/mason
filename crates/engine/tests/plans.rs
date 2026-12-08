// SPDX-License-Identifier: GPL-3.0-or-later
//! Release plans in the reducer (task 1700, decision 1848).
mod common;
use common::*;
use mason_core::*;
use mason_engine::{reduce_in_place, ReduceError, World};
use EventKind as E;

fn create(s: &mut Sim, members: Vec<TaskId>, id: u64) -> Result<Vec<Effect>, ReduceError> {
    s.try_ev(E::ReleasePlanCreated {
        plan: PlanId(id),
        project: P,
        train: "app".into(),
        members,
        version: Some("1.0.0".into()),
        action: PlanAction::Start,
        ci_override: None,
    })
}

fn plan(s: &Sim) -> &ReleasePlan {
    &s.w.plans[&PlanId(1)]
}

fn state_of(s: &Sim) -> impl Fn(TaskId) -> Option<State> + '_ {
    |t| s.w.tasks.get(&t).map(|x| x.state)
}

#[test]
fn landing_two_of_three_moves_only_the_progress() {
    let mut s = Sim::new();
    let tasks: Vec<TaskId> = (0..3).map(|_| s.task_in(State::Developing)).collect();
    create(&mut s, tasks.clone(), 1).unwrap();
    let step = plan(&s).next(&state_of(&s));
    assert_eq!(step, PlanStep::Wait);
    for t in &tasks[..2] {
        for _ in 0..4 {
            s.ok(E::StepSucceeded {
                task: *t,
                next: None,
            });
        }
    }
    assert_eq!(s.state(tasks[0]), State::Landed);
    assert_eq!(plan(&s).progress(&state_of(&s)), (2, 3));
    assert_eq!(plan(&s).next(&state_of(&s)), PlanStep::Wait);
}

#[test]
fn a_cancelled_member_raises_a_card_and_build_without_it_drops_it() {
    let mut s = Sim::new();
    let a = s.task_in(State::Landed);
    let b = s.task_in(State::Landed);
    let c = s.task_in(State::Canceled);
    create(&mut s, vec![a, b, c], 1).unwrap();
    let PlanStep::Raise(card) = plan(&s).next(&state_of(&s)) else {
        panic!("expected a card");
    };
    assert_eq!((card.kind, card.task), (CardKind::Member, Some(c)));
    s.ok(E::ReleasePlanCardRaised {
        plan: PlanId(1),
        card,
    });
    assert_eq!(plan(&s).next(&state_of(&s)), PlanStep::Wait);
    s.ok(E::ReleasePlanCardAnswered {
        plan: PlanId(1),
        answer: "build".into(),
    });
    assert_eq!(plan(&s).live(), vec![a, b]);
    assert_eq!(plan(&s).next(&state_of(&s)), PlanStep::Start);
    s.ok(E::ReleasePlanStarting { plan: PlanId(1) });
    assert_eq!(plan(&s).next(&state_of(&s)), PlanStep::Wait);
    s.ok(E::ReleasePlanBuildStarted {
        plan: PlanId(1),
        build: 4,
    });
    assert_eq!(plan(&s).phase, PlanPhase::Closed("started".into()));
    assert_eq!(plan(&s).build, Some(4));
}

#[test]
fn one_open_plan_per_train() {
    let mut s = Sim::new();
    let a = s.task_in(State::Developing);
    create(&mut s, vec![a], 1).unwrap();
    assert!(matches!(
        create(&mut s, vec![a], 2),
        Err(ReduceError::PlanRefused(_))
    ));
    s.ok(E::ReleasePlanCancelled {
        plan: PlanId(1),
        reason: "x".into(),
    });
    create(&mut s, vec![a], 2).unwrap();
    assert!(matches!(
        s.try_ev(E::ReleasePlanStarting { plan: PlanId(9) }),
        Err(ReduceError::UnknownPlan(_))
    ));
}

#[test]
fn a_plan_is_rebuilt_by_replay() {
    let mut s = Sim::new();
    let a = s.task_in(State::Developing);
    create(&mut s, vec![a], 1).unwrap();
    s.ok(E::ReleasePlanMembersChanged {
        plan: PlanId(1),
        added: vec![],
        dropped: vec![a],
    });
    let mut w = World::new();
    let events = [
        E::ProjectRegistered {
            project: P,
            name: "p".into(),
        },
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
        E::ReleasePlanCreated {
            plan: PlanId(1),
            project: P,
            train: "app".into(),
            members: vec![a],
            version: Some("1.0.0".into()),
            action: PlanAction::Start,
            ci_override: None,
        },
        E::ReleasePlanMembersChanged {
            plan: PlanId(1),
            added: vec![],
            dropped: vec![a],
        },
    ];
    for (i, kind) in events.into_iter().enumerate() {
        reduce_in_place(
            &mut w,
            &Event {
                at: Timestamp(i as u64 + 1),
                kind,
            },
        )
        .unwrap();
    }
    assert_eq!(w.plans[&PlanId(1)].members, plan(&s).members);
    assert_eq!(w.plans[&PlanId(1)].live(), vec![]);
    assert_eq!(w.next_plan_id(), PlanId(2));
}
