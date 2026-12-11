// SPDX-License-Identifier: GPL-3.0-or-later
//! Owner-action tasks: queued, waiting on the owner, never admitted.
mod common;
use common::*;
use mason_core::owner_action::*;
use mason_core::*;
use mason_engine::ReduceError;
use EventKind as E;

fn item(name: &str) -> ActionItem {
    ActionItem {
        name: name.into(),
        scope: ActionScope::Repo,
        how: "add it".into(),
        encode: String::new(),
        verify: String::new(),
        blocks: vec![],
    }
}

fn file(s: &mut Sim, blockers: Vec<TaskId>) -> TaskId {
    let fx = s.ok(E::OwnerActionFiled {
        project: ProjectId(1),
        title: "secrets".into(),
        checklist: vec![item("A"), item("B")],
        blockers,
        body: format!("the summary; mason task tick {} A", TASK_ID_MARK),
    });
    match fx[0] {
        Effect::TaskCreated { task } => task,
        ref e => panic!("{e:?}"),
    }
}

#[test]
fn it_waits_on_the_owner_and_cannot_be_admitted() {
    let mut s = Sim::new();
    let t = file(&mut s, vec![]);
    assert_eq!(s.state(t), State::Queued);
    // The reducer fills in the task's own id.
    assert_eq!(
        s.w.tasks[&t].body,
        format!("the summary; mason task tick {} A", t.0)
    );
    assert_eq!(
        s.activity(t),
        Activity::Waiting(WaitReason::On(OWNER_ACTION_WAIT.into()))
    );
    assert!(matches!(
        s.try_ev(E::Admitted {
            task: t,
            entry: None
        }),
        Err(ReduceError::NotClaimable(_))
    ));
    assert_eq!(s.w.owner_actions[&t].len(), 2);
}

#[test]
fn a_blocked_one_is_held_and_ticks_are_recorded() {
    let mut s = Sim::new();
    let b = s.file(false, false);
    let t = file(&mut s, vec![b]);
    assert!(matches!(s.activity(t), Activity::Held(_)));
    s.ok(E::OwnerActionTicked {
        task: t,
        item: "A".into(),
    });
    assert!(s.w.owner_ticks[&t].contains("A"));
    assert!(matches!(
        s.try_ev(E::OwnerActionTicked {
            task: t,
            item: "Z".into()
        }),
        Err(ReduceError::UnknownChecklistItem(_))
    ));
}

#[test]
fn an_untick_clears_a_ticked_item_and_refuses_the_rest() {
    let mut s = Sim::new();
    let t = file(&mut s, vec![]);
    let un = |item: &str| E::OwnerActionUnticked {
        task: t,
        item: item.into(),
    };
    // Not ticked yet.
    assert!(matches!(
        s.try_ev(un("A")),
        Err(ReduceError::UnknownChecklistItem(_))
    ));
    s.ok(E::OwnerActionTicked {
        task: t,
        item: "A".into(),
    });
    s.ok(un("A"));
    assert!(!s.w.owner_ticks[&t].contains("A"));
    // Twice, and an unknown item.
    assert!(s.try_ev(un("A")).is_err());
    assert!(matches!(
        s.try_ev(un("Z")),
        Err(ReduceError::UnknownChecklistItem(_))
    ));
}

#[test]
fn it_closes_with_closed_no_change_and_needs_a_checklist() {
    let mut s = Sim::new();
    let t = file(&mut s, vec![]);
    s.ok(E::ClosedNoChange {
        task: t,
        reason: "all present".into(),
    });
    assert_eq!(s.state(t), State::Landed);
    assert_eq!(s.w.tasks[&t].landed, Some(LandedOutcome::ClosedNoChange));
    assert!(matches!(
        s.try_ev(E::OwnerActionFiled {
            project: ProjectId(1),
            title: "x".into(),
            checklist: vec![],
            blockers: vec![],
            body: String::new(),
        }),
        Err(ReduceError::EmptyChecklist)
    ));
}

#[test]
fn a_revision_changes_only_the_fields_it_gives_and_never_ticks() {
    let mut s = Sim::new();
    let t = file(&mut s, vec![]);
    s.ok(E::OwnerActionItemRevised {
        task: t,
        item: "B".into(),
        how: Some("add it as an environment secret".into()),
        encode: None,
        verify: Some("the workflow reads it".into()),
        blocks: Some(vec![ActionBlock::Text { text: "t".into() }]),
    });
    let b = &s.w.owner_actions[&t][1];
    assert_eq!(b.how, "add it as an environment secret");
    assert_eq!(b.verify, "the workflow reads it");
    assert_eq!(b.encode, "");
    assert_eq!(b.blocks, vec![ActionBlock::Text { text: "t".into() }]);
    assert_eq!(s.w.owner_actions[&t][0].how, "add it");
    assert!(s.w.owner_actions[&t][0].blocks.is_empty());
    assert!(s.w.owner_ticks.get(&t).is_none_or(|x| x.is_empty()));
    assert!(matches!(
        s.try_ev(E::OwnerActionItemRevised {
            task: t,
            item: "Z".into(),
            how: Some("x".into()),
            encode: None,
            verify: None,
            blocks: None,
        }),
        Err(ReduceError::UnknownChecklistItem(_))
    ));
}
