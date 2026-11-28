// SPDX-License-Identifier: GPL-3.0-or-later
//! `started_at`: the time of a task's first admission, which orders every queue (#1273).
mod common;
use common::*;
use mason_core::*;
use EventKind as E;

fn started(s: &Sim, t: TaskId) -> Option<u64> {
    s.w.tasks[&t].started_at.map(|x| x.0)
}

#[test]
fn a_filed_task_has_none_and_the_first_admission_sets_it() {
    let mut s = Sim::new();
    let t = s.file(false, false);
    assert_eq!(started(&s, t), None);
    s.try_at(
        200,
        E::Admitted {
            task: t,
            entry: None,
        },
    )
    .unwrap();
    assert_eq!(started(&s, t), Some(200));
}

#[test]
fn a_send_back_keeps_it() {
    let mut s = Sim::new();
    let t = s.file(false, false);
    s.try_at(
        200,
        E::Admitted {
            task: t,
            entry: None,
        },
    )
    .unwrap();
    for at in [300, 400] {
        s.try_at(
            at,
            E::StepSucceeded {
                task: t,
                next: None,
            },
        )
        .unwrap();
    }
    assert_eq!(s.state(t), State::Testing);
    s.try_at(
        500,
        E::SentBack {
            task: t,
            reason: "red".into(),
            to_step: String::new(),
        },
    )
    .unwrap();
    assert_eq!(s.state(t), State::Developing);
    assert_eq!(started(&s, t), Some(200), "a send-back keeps the place");
}

#[test]
fn a_revived_task_gets_a_new_one() {
    let mut s = Sim::new();
    let t = s.file(false, false);
    s.try_at(
        200,
        E::Admitted {
            task: t,
            entry: None,
        },
    )
    .unwrap();
    s.try_at(
        300,
        E::Canceled {
            task: t,
            delete_branch: false,
        },
    )
    .unwrap();
    assert_eq!(started(&s, t), Some(200), "cancelling keeps it");
    s.try_at(900, E::Revived { task: t }).unwrap();
    assert_eq!(started(&s, t), Some(900), "a revived task starts over");
}
