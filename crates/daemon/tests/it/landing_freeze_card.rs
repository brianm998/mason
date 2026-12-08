// SPDX-License-Identifier: GPL-3.0-or-later

//! The Landing page names a frozen project and its reason (#2050): a base-CI freeze whose fix
//! task is still `proposed`, during a takeover drain, shows the page note, the card's fix-task
//! line with an Approve offer, the failing run, what is running on the base now, and both holds.

use crate::support;
use mason_core::ci_watch::{JobState, RunRef, State as WatchState, WorkflowState};
use mason_core::*;
use mason_daemon::ci_watch::{encode, LatestRun, Saved};
use support::*;

#[test]
fn a_base_ci_freeze_with_a_proposed_fix_during_a_drain_shows_every_reason() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    // Task ids start at 0 here and the protocol reads 0 as "no task": use a later one.
    file_task(&d, "first");
    let fix = file_task_as(
        &d,
        "Fix the base",
        "fix it",
        true,
        TrustSource::OwnerAgent,
        true,
    );
    let mut watch = WatchState::default();
    let mut ws = WorkflowState {
        last_run: 1,
        ..Default::default()
    };
    ws.jobs.insert(
        "static".into(),
        JobState {
            red: true,
            freeze: true,
            ticket: Some(fix.0),
            last_red: RunRef {
                run: 1,
                sha: "aaaaaaaaaaaa".into(),
                url: "https://example.test/runs/1".into(),
                at_ms: 1,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    watch.workflows.insert("CI".into(), ws);
    let saved = Saved {
        state: watch,
        latest: Some(LatestRun {
            sha: "bbbbbbbbbbbb".into(),
            url: "https://example.test/runs/2".into(),
            created_ms: 2,
            conclusion: None,
        }),
        ..Default::default()
    };
    d.store
        .put_ci_watch_state("scratch", &encode(&saved), 1)
        .unwrap();
    d.store
        .set_ci_freeze(
            "scratch",
            "static red on main (the base branch's own CI)",
            Some(fix.0),
            1,
        )
        .unwrap();
    d.landing().set_draining(true);

    let world = d.world().unwrap();
    let v = mason_daemon::views::Ctx::new(&d, &world).landing("");
    assert!(v.frozen);
    assert!(
        v.note.contains("scratch")
            && v.note.contains("static red on main")
            && v.note.contains("green on the base branch"),
        "{}",
        v.note
    );
    assert!(!v.note.contains("post-land suites"), "{}", v.note);
    let card = &v.cards[0];
    let f = &card.freezes[0];
    assert_eq!(
        f.fix_task_state,
        "proposed",
        "fix {} freeze {:?} task {:?}",
        fix.0,
        f,
        world.tasks.get(&fix).map(|t| t.state)
    );
    assert!(f.fix_needs_approval);
    assert_eq!(
        f.fix_note,
        format!("fix task #{} is waiting for your approval", fix.0)
    );
    assert_eq!(f.run_url, "https://example.test/runs/1");
    assert_eq!(f.lifting, "lifting: CI running on bbbbbbb");
    assert_eq!(card.holds.len(), 2, "{:?}", card.holds);
    assert!(card.holds[0].starts_with("frozen: "), "{:?}", card.holds);
    assert!(
        card.holds[1].starts_with("held for the takeover"),
        "{:?}",
        card.holds
    );
    d.landing().set_draining(false);
}
