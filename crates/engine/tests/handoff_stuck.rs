// SPDX-License-Identifier: GPL-3.0-or-later
//! Task 2097: an answer enters the state of the step it names, and explore returns are counted
//! up to the cap the daemon enforces.
mod common;
use common::*;
use mason_core::*;
use EventKind as E;
use State as S;

fn admitted_exploring(sim: &mut Sim) -> TaskId {
    let t = sim.file(false, false);
    sim.ok(E::Admitted {
        task: t,
        entry: Some(Entry {
            def: "h".into(),
            step: "explore".into(),
            state: S::Exploring,
            route: Route::Explore,
        }),
    });
    t
}

fn ask(sim: &mut Sim, t: TaskId) -> DecisionId {
    let fx = sim.ok(E::QuestionAsked {
        task: t,
        question: "q".into(),
    });
    let Some(Effect::AskOwner { decision, .. }) = fx.last().cloned() else {
        panic!("{fx:?}")
    };
    decision
}

#[test]
fn an_answer_naming_an_explore_step_reopens_exploring() {
    let mut sim = Sim::new();
    let t = admitted_exploring(&mut sim);
    let decision = ask(&mut sim, t);
    sim.ok(E::Answered {
        task: t,
        decision,
        answer: "more".into(),
        step: "explore".into(),
    });
    assert_eq!(sim.state(t), S::Exploring);
    assert_eq!(sim.w.tasks[&t].step, "explore");
}

#[test]
fn an_answer_naming_a_develop_step_or_none_resumes_developing() {
    let mut sim = Sim::new();
    let t = admitted_exploring(&mut sim);
    let decision = ask(&mut sim, t);
    sim.ok(E::Answered {
        task: t,
        decision,
        answer: "go".into(),
        step: "develop".into(),
    });
    assert_eq!(sim.state(t), S::Developing);
    let decision = ask(&mut sim, t);
    sim.ok(E::Answered {
        task: t,
        decision,
        answer: "go".into(),
        step: String::new(),
    });
    assert_eq!(sim.state(t), S::Developing);
}

#[test]
fn explore_returns_are_counted_up_to_the_cap() {
    let mut sim = Sim::new();
    let t = admitted_exploring(&mut sim);
    for n in 1..=MAX_EXPLORE_RETURNS {
        sim.ok(E::StepSucceeded {
            task: t,
            next: None,
        });
        sim.ok(E::ExplorationRequested {
            task: t,
            reason: "again".into(),
            to_step: "explore".into(),
        });
        assert_eq!(sim.w.tasks[&t].explore_returns, n);
        assert_eq!(sim.state(t), S::Exploring);
    }
}
