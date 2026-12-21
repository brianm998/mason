// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3435: a red batch whose own cause search still runs reads `fixing` and starts no
//! diagnosis; one whose search ended starts one; a release the gate refused for a red base is
//! tied to the base's open fix task. Nothing here asserts a duration.

use mason_core::landing_step::{Entry, StepId};
use mason_core::*;
use mason_daemon::diagproblem::{to_start, Cand};
use mason_daemon::problems::{is_base_red_refusal, resolve, search_line, Seen};

fn entry(step: StepId, left: Option<u64>, outcome: &str) -> Entry {
    Entry {
        step,
        round: 1,
        entered_ms: 10,
        left_ms: left,
        outcome: outcome.into(),
    }
}

fn cand(state: &str) -> Cand {
    Cand {
        key: "batch:app:2020".into(),
        kind: "red_batch".into(),
        fix_state: state.into(),
    }
}

/// What `fix_state` says of a red batch with these step entries.
fn state_of(entries: &[Entry]) -> &'static str {
    match search_line(entries) {
        Some(_) => "fixing",
        None => "none",
    }
}

#[test]
fn a_red_batch_still_finding_its_cause_reads_fixing_and_starts_no_diagnosis() {
    let entries = [
        entry(StepId::Forming, Some(11), "done"),
        entry(StepId::Suites, Some(12), "failed"),
        entry(StepId::FindingCause, None, ""),
    ];
    let line = search_line(&entries).expect("the cause search is running");
    assert!(line.contains("finding the cause (rung"), "{line}");
    let state = state_of(&entries);
    assert_eq!(state, "fixing");
    assert!(to_start(&[cand(state)], &[], "app", 1_000, 6).is_empty());
    // The fix-forward rung counts too.
    let fixing = [entry(StepId::Fixing, None, "")];
    assert!(search_line(&fixing).is_some());
}

#[test]
fn a_red_batch_whose_cause_search_ended_with_no_verdict_starts_one() {
    let entries = [
        entry(StepId::Suites, Some(12), "failed"),
        entry(StepId::FindingCause, Some(20), "done"),
    ];
    assert!(search_line(&entries).is_none());
    let state = state_of(&entries);
    assert_eq!(state, "none");
    assert_eq!(
        to_start(&[cand(state)], &[], "app", 1_000, 6),
        vec!["batch:app:2020"]
    );
}

fn refused(reason: &str) -> BuildRecord {
    BuildRecord {
        id: ReleaseId(7),
        project: ProjectId(1),
        train: "app".into(),
        build: 12,
        version: "0.1.1".into(),
        tag: "v0.1.1-12".into(),
        base_sha: "abc".into(),
        trigger: "nightly".into(),
        previous_build: None,
        last_public: None,
        landed: 0,
        incoming: 0,
        log_path: String::new(),
        ci_override: String::new(),
        created_at: Timestamp(0),
        steps: vec![ReleaseStep {
            name: "gate".into(),
            state: ReleaseStepState::Failed,
            started_at: Timestamp(0),
            ended_at: None,
            reason: reason.into(),
        }],
        runs: vec![],
        artifacts: vec![],
        notes: String::new(),
        notes_edited: false,
        notes_lines: vec![],
        since_build: vec![],
        notes_source: String::new(),
        notes_baseline: String::new(),
        stale_for: None,
        outcome: Some(ReleaseOutcome::FailedBeforeUpload),
        errors: vec![reason.into()],
        cancel_reason: String::new(),
        visibility: ReleaseVisibility::Draft,
        observed: String::new(),
    }
}

#[test]
fn a_release_refused_for_base_red_names_the_base_fix_task() {
    assert!(is_base_red_refusal(&refused(
        "base-red: the base branch is red; fix it first"
    )));
    assert!(!is_base_red_refusal(&refused("ci-not-green: CI is red")));
    // The base's open fix task is then the release's fix.
    let f = resolve(&Seen {
        fix_task: Some(77),
        ..Seen::default()
    });
    assert_eq!((f.state, f.task), ("fixing", 77));
}
