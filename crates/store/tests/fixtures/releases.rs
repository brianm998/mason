// SPDX-License-Identifier: GPL-3.0-or-later

//! The events of a fake build, shared by the engine and store tests and by the
//! release_fake example (scripts/exit/s1657.sh). Included with `#[path]`.

use mason_core::*;

pub const PROJECT: ProjectId = ProjectId(1);

pub fn odd() -> &'static str {
    "tab\there\nnew\\line\r\u{1F600} ünï"
}

fn at(t: u64, kind: EventKind) -> Event {
    Event {
        at: Timestamp(t),
        kind,
    }
}

pub fn register() -> Event {
    at(
        1,
        EventKind::ProjectRegistered {
            project: PROJECT,
            name: "fake".into(),
        },
    )
}

pub fn created(train: &str, build: u64, t: u64) -> Event {
    at(
        t,
        EventKind::ReleaseBuildCreated {
            project: PROJECT,
            train: train.into(),
            build,
            version: "3.0.4".into(),
            tag: format!("v3.0.4-{build}"),
            base_sha: "0123abc".into(),
            trigger: "owner".into(),
            previous_build: build.checked_sub(1).filter(|b| *b > 0),
            last_public: None,
            landed: 2,
            incoming: 1,
            log_path: format!("/tmp/releases/{train}-{build}.log"),
        },
    )
}

/// A whole build: steps with timings, a provider run, an artifact, notes, an outcome and
/// a visibility change, with odd text in the free-form fields.
pub fn fake_build(train: &str, build: u64, t0: u64) -> Vec<Event> {
    let key = |train: &str| (PROJECT, train.to_string(), build);
    let (p, tr, b) = key(train);
    vec![
        created(train, build, t0),
        at(
            t0 + 1,
            EventKind::ReleaseStepStarted {
                project: p,
                train: tr.clone(),
                build: b,
                step: "releasable".into(),
            },
        ),
        at(
            t0 + 5,
            EventKind::ReleaseStepDone {
                project: p,
                train: tr.clone(),
                build: b,
                step: "releasable".into(),
            },
        ),
        at(
            t0 + 6,
            EventKind::ReleaseStepStarted {
                project: p,
                train: tr.clone(),
                build: b,
                step: "build".into(),
            },
        ),
        at(
            t0 + 7,
            EventKind::ReleaseProviderRunAttached {
                project: p,
                train: tr.clone(),
                build: b,
                step: "build".into(),
                provider: "github".into(),
                run_id: "9001".into(),
                url: "https://example.invalid/runs/9001".into(),
            },
        ),
        at(
            t0 + 20,
            EventKind::ReleaseStepFailed {
                project: p,
                train: tr.clone(),
                build: b,
                step: "build".into(),
                reason: odd().into(),
            },
        ),
        at(
            t0 + 21,
            EventKind::ReleaseStepSkipped {
                project: p,
                train: tr.clone(),
                build: b,
                step: "destinations".into(),
            },
        ),
        at(
            t0 + 22,
            EventKind::ReleaseArtifactRecorded {
                project: p,
                train: tr.clone(),
                build: b,
                name: "app.ipa".into(),
                location: odd().into(),
            },
        ),
        at(
            t0 + 23,
            EventKind::ReleaseNotesDrafted {
                project: p,
                train: tr.clone(),
                build: b,
                text: format!("notes {}", odd()),
            },
        ),
        at(
            t0 + 24,
            EventKind::ReleaseNotesEdited {
                project: p,
                train: tr.clone(),
                build: b,
                text: format!("edited {}", odd()),
            },
        ),
        at(
            t0 + 25,
            EventKind::ReleaseOutcomeRecorded {
                project: p,
                train: tr.clone(),
                build: b,
                outcome: ReleaseOutcome::FailedAfterUpload,
                errors: vec![odd().into(), "second".into()],
            },
        ),
        at(
            t0 + 26,
            EventKind::ReleaseVisibilityChanged {
                project: p,
                train: tr,
                build: b,
                visibility: ReleaseVisibility::Failed,
                observed: odd().into(),
            },
        ),
    ]
}
