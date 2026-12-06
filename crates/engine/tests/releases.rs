// SPDX-License-Identifier: GPL-3.0-or-later

use mason_core::*;
use mason_engine::{reduce, reduce_in_place, ReduceError, World};

#[path = "../../store/tests/fixtures/releases.rs"]
mod fixture;

fn fold(events: &[Event]) -> World {
    let mut w = World::new();
    for e in events {
        reduce_in_place(&mut w, e).unwrap_or_else(|x| panic!("{e:?}: {x:?}"));
    }
    w
}

fn all() -> Vec<Event> {
    let mut v = vec![fixture::register()];
    v.extend(fixture::fake_build("app", 1, 10));
    v
}

fn refused(w: &World, e: Event) -> ReduceError {
    let before = w.clone();
    let err = reduce(w, &e).expect_err("refused");
    assert!(*w == before, "a refusal changes nothing");
    let mut copy = w.clone();
    assert_eq!(reduce_in_place(&mut copy, &e).unwrap_err(), err);
    assert!(copy == before, "in place too");
    err
}

fn key(train: &str, build: u64) -> (ProjectId, String, u64) {
    (fixture::PROJECT, train.into(), build)
}

#[test]
fn replaying_a_fake_build_yields_one_record() {
    let events = all();
    let w = fold(&events);
    assert_eq!(w.releases.len(), 1);
    let r = w.release_of(fixture::PROJECT, "app", 1).unwrap();
    assert_eq!(
        (r.id, r.version.as_str(), r.tag.as_str()),
        (ReleaseId(1), "3.0.4", "v3.0.4-1")
    );
    assert_eq!((r.landed, r.incoming, r.previous_build), (2, 1, None));
    assert_eq!(r.created_at, Timestamp(10));
    let steps: Vec<_> = r
        .steps
        .iter()
        .map(|s| {
            (
                s.name.as_str(),
                s.state,
                s.started_at.0,
                s.ended_at.map(|t| t.0),
            )
        })
        .collect();
    assert_eq!(
        steps,
        vec![
            ("releasable", ReleaseStepState::Done, 11, Some(15)),
            ("build", ReleaseStepState::Failed, 16, Some(30)),
            ("destinations", ReleaseStepState::Skipped, 31, Some(31)),
        ]
    );
    assert_eq!(r.steps[1].reason, fixture::odd());
    assert_eq!(r.runs.len(), 1);
    assert_eq!(r.runs[0].run_id, "9001");
    assert_eq!(r.artifacts[0].location, fixture::odd());
    assert_eq!(r.notes, format!("edited {}", fixture::odd()));
    assert!(r.notes_edited);
    assert_eq!(r.outcome, Some(ReleaseOutcome::FailedAfterUpload));
    assert_eq!(r.errors.len(), 2);
    assert_eq!(r.visibility, ReleaseVisibility::Failed);
    assert_eq!(r.observed, fixture::odd());
    // The same events, replayed again, give an equal world.
    assert!(fold(&events) == w);
}

#[test]
fn a_cancel_ends_the_build() {
    let mut w = fold(&[fixture::register(), fixture::created("app", 1, 5)]);
    let (p, t, b) = key("app", 1);
    let cancel = Event {
        at: Timestamp(6),
        kind: EventKind::ReleaseCancelled {
            project: p,
            train: t.clone(),
            build: b,
            reason: "owner".into(),
        },
    };
    reduce_in_place(&mut w, &cancel).unwrap();
    let r = w.release_of(p, "app", 1).unwrap();
    assert_eq!(r.outcome, Some(ReleaseOutcome::Cancelled));
    assert_eq!(r.cancel_reason, "owner");
    assert!(matches!(
        refused(&w, cancel),
        ReduceError::ReleaseFinished(_)
    ));
}

#[test]
fn build_numbers_only_go_up() {
    let mut w = fold(&[fixture::register(), fixture::created("app", 3, 5)]);
    assert_eq!(w.next_build_number(fixture::PROJECT, "app"), 4);
    assert_eq!(w.next_build_number(fixture::PROJECT, "web"), 1);
    for n in [3, 2, 1] {
        assert!(matches!(
            refused(&w, fixture::created("app", n, 6)),
            ReduceError::BuildNumberTaken { build, highest: 3, .. } if build == n
        ));
    }
    // Another train has its own numbers; gaps are fine.
    reduce_in_place(&mut w, &fixture::created("web", 1, 7)).unwrap();
    reduce_in_place(&mut w, &fixture::created("app", 9, 8)).unwrap();
    assert_eq!(w.next_build_number(fixture::PROJECT, "app"), 10);
    assert_eq!(
        w.release_of(fixture::PROJECT, "web", 1).unwrap().id,
        ReleaseId(2)
    );
}

#[test]
fn refusals_change_nothing() {
    let w = fold(&all());
    // An unknown project.
    let mut e = fixture::created("app", 7, 40);
    if let EventKind::ReleaseBuildCreated { project, .. } = &mut e.kind {
        *project = ProjectId(9);
    }
    assert!(matches!(refused(&w, e), ReduceError::UnknownProject(_)));
    // A build that was never created.
    let (p, t, _) = key("app", 1);
    let at = Timestamp(50);
    let ev = |kind| Event { at, kind };
    assert!(matches!(
        refused(
            &w,
            ev(EventKind::ReleaseVisibilityChanged {
                project: p,
                train: t.clone(),
                build: 5,
                visibility: ReleaseVisibility::Public,
                observed: String::new(),
            })
        ),
        ReduceError::UnknownRelease { build: 5, .. }
    ));
    // The build is finished: steps, runs and artifacts are refused.
    let step = |step: &str| EventKind::ReleaseStepStarted {
        project: p,
        train: t.clone(),
        build: 1,
        step: step.into(),
    };
    assert!(matches!(
        refused(&w, ev(step("new"))),
        ReduceError::ReleaseFinished(_)
    ));
    assert!(matches!(
        refused(
            &w,
            ev(EventKind::ReleaseArtifactRecorded {
                project: p,
                train: t.clone(),
                build: 1,
                name: "x".into(),
                location: "y".into()
            })
        ),
        ReduceError::ReleaseFinished(_)
    ));
    // Visibility and notes still apply after the end.
    let mut w2 = w.clone();
    reduce_in_place(
        &mut w2,
        &ev(EventKind::ReleaseVisibilityChanged {
            project: p,
            train: t.clone(),
            build: 1,
            visibility: ReleaseVisibility::Discarded,
            observed: "draft gone".into(),
        }),
    )
    .unwrap();
    assert_eq!(
        w2.release_of(p, "app", 1).unwrap().visibility,
        ReleaseVisibility::Discarded
    );
}

#[test]
fn a_step_starts_once_and_ends_once() {
    let mut w = fold(&[fixture::register(), fixture::created("app", 1, 5)]);
    let (p, t, b) = key("app", 1);
    let ev = |kind| Event {
        at: Timestamp(9),
        kind,
    };
    let started = |s: &str| {
        ev(EventKind::ReleaseStepStarted {
            project: p,
            train: t.clone(),
            build: b,
            step: s.into(),
        })
    };
    let done = |s: &str| {
        ev(EventKind::ReleaseStepDone {
            project: p,
            train: t.clone(),
            build: b,
            step: s.into(),
        })
    };
    // Ending a step that never started.
    assert!(matches!(
        refused(&w, done("gate")),
        ReduceError::StepOrder { .. }
    ));
    reduce_in_place(&mut w, &started("gate")).unwrap();
    assert!(matches!(
        refused(&w, started("gate")),
        ReduceError::StepOrder { .. }
    ));
    reduce_in_place(&mut w, &done("gate")).unwrap();
    assert!(matches!(
        refused(&w, done("gate")),
        ReduceError::StepOrder { .. }
    ));
}
