// SPDX-License-Identifier: GPL-3.0-or-later

//! The release provider interface, driven by the fake (task 1687).

use crate::support::release_fake::{FakeRelease, Scenario};
use mason_adapter_api::release_provider::*;
use mason_adapter_api::service::ErrorKind;
use std::sync::Arc;

fn rel() -> ReleaseRef {
    ReleaseRef {
        version: "3.0.4".into(),
        build: 7,
        sha: "abc".into(),
        tag: "v3.0.4-7".into(),
    }
}

fn run(sc: Scenario) -> (Arc<dyn ReleaseProvider>, Arc<FakeRelease>, RunRef) {
    let f = Arc::new(FakeRelease::new());
    let p: Arc<dyn ReleaseProvider> = f.clone();
    let r = p.start(&rel()).unwrap();
    f.script(sc);
    (p, f, r)
}

fn outcome(sc: Scenario) -> Option<Outcome> {
    let (p, _, r) = run(sc);
    classify(&p.outcome(&r).unwrap())
}

#[test]
fn ready() {
    assert_eq!(outcome(Scenario::Ready), Some(Outcome::Ready));
}

#[test]
fn failed_before_upload() {
    assert_eq!(
        outcome(Scenario::FailedBeforeUpload),
        Some(Outcome::FailedBeforeUpload)
    );
}

#[test]
fn failed_after_upload() {
    assert_eq!(
        outcome(Scenario::FailedAfterUpload),
        Some(Outcome::FailedAfterUpload)
    );
}

#[test]
fn unconfirmed() {
    assert_eq!(outcome(Scenario::Unconfirmed), Some(Outcome::Unconfirmed));
}

#[test]
fn cancelled() {
    assert_eq!(outcome(Scenario::Cancelled), Some(Outcome::Cancelled));
}

#[test]
fn running_has_no_outcome_and_cancel_ends_it() {
    let (p, _, r) = run(Scenario::Running);
    assert_eq!(classify(&p.outcome(&r).unwrap()), None);
    assert_eq!(p.poll(&r).unwrap().state, RunState::Running);
    assert!(p.cancel(&r).unwrap());
    assert_eq!(classify(&p.outcome(&r).unwrap()), Some(Outcome::Cancelled));
    assert!(!p.cancel(&r).unwrap());
}

#[test]
fn visibility_draft_published_and_missing() {
    let (p, f, _) = run(Scenario::Ready);
    assert_eq!(p.visibility("v3.0.4-7").unwrap(), Visibility::Draft);
    f.owner_publishes("v3.0.4-7");
    assert_eq!(p.visibility("v3.0.4-7").unwrap(), Visibility::Published);
    assert_eq!(p.visibility("v9-9").unwrap(), Visibility::Missing);
}

#[test]
fn delete_draft_rules() {
    // Owner may delete a draft; the runner may delete its failed-before-upload build.
    let (p, f, _) = run(Scenario::Ready);
    p.delete_draft("v3.0.4-7", DeleteBy::Owner).unwrap();
    assert_eq!(p.visibility("v3.0.4-7").unwrap(), Visibility::Missing);
    assert_eq!(f.deleted(), vec!["v3.0.4-7".to_string()]);

    let (p, _, _) = run(Scenario::FailedBeforeUpload);
    p.delete_draft("v3.0.4-7", DeleteBy::RunnerFailedBeforeUpload)
        .unwrap();

    // The runner may not delete once an upload started.
    let (p, _, _) = run(Scenario::FailedAfterUpload);
    let e = p
        .delete_draft("v3.0.4-7", DeleteBy::RunnerFailedBeforeUpload)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert_eq!(p.visibility("v3.0.4-7").unwrap(), Visibility::Draft);

    // Nobody deletes a published release.
    let (p, f, _) = run(Scenario::Ready);
    f.owner_publishes("v3.0.4-7");
    for by in [DeleteBy::Owner, DeleteBy::RunnerFailedBeforeUpload] {
        let e = p.delete_draft("v3.0.4-7", by).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Invalid);
    }
    assert_eq!(p.visibility("v3.0.4-7").unwrap(), Visibility::Published);
}

#[test]
fn locate_needs_the_tag_and_the_sha() {
    let (p, _, r) = run(Scenario::Running);
    assert_eq!(p.locate("v3.0.4-7", "abc").unwrap(), Some(r.clone()));
    assert_eq!(p.locate("v3.0.4-7", "other").unwrap(), None);
    assert_eq!(p.locate("v3.0.4-8", "abc").unwrap(), None);
    assert_eq!(p.resume("v3.0.4-7").unwrap(), Some(r));
}

#[test]
fn rerun_failed_after_failed_after_upload() {
    let (p, f, r) = run(Scenario::FailedAfterUpload);
    let r2 = p.rerun_failed(&r).unwrap();
    assert_ne!(r, r2);
    f.script(Scenario::Ready);
    assert_eq!(classify(&p.outcome(&r2).unwrap()), Some(Outcome::Ready));
}

#[test]
fn plan_lists_what_is_missing() {
    let (p, _, _) = run(Scenario::Ready);
    let mut r = rel();
    assert!(p.plan(&r).unwrap().missing.is_empty());
    r.sha.clear();
    assert_eq!(p.plan(&r).unwrap().missing, vec!["sha".to_string()]);
    assert!(!p.artifacts(&RunRef("run-1".into())).unwrap().is_empty());
}

#[test]
fn ready_then_published() {
    let (p, f, r) = run(Scenario::Ready);
    let recorded = classify(&p.outcome(&r).unwrap());
    assert_eq!(recorded, Some(Outcome::Ready));
    assert_eq!(p.visibility("v3.0.4-7").unwrap(), Visibility::Draft);
    f.owner_publishes("v3.0.4-7");
    assert_eq!(p.visibility("v3.0.4-7").unwrap(), Visibility::Published);
    // Visibility is a separate axis: the run's outcome is unchanged.
    assert_eq!(classify(&p.outcome(&r).unwrap()), recorded);
}
