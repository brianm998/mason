// SPDX-License-Identifier: GPL-3.0-or-later

//! #3569: the same test red with the same first error in two batches that share no task, on
//! bases in line, is red at the base: ledgered at once, one fix task, excused in both.
//!
//! The fixture is `landing_base_check_first`'s with a base that reads green, so only the
//! comparison of the two batches can ledger anything. The negative tests change one field of
//! what the first batch left behind before the second one forms.

use crate::landing_base_check_first::{fx, red_batch, Fx};
use crate::support::*;
use mason_core::TaskId;
use mason_daemon::cross_batch_red::{self, Sighting};

/// Batch 1: `bad` goes back for `known_red`, `two` lands. Returns what it left behind.
fn first_batch() -> (Fx, Sighting) {
    let f = fx(false);
    f.fail_alone();
    red_batch(&f, false);
    let (out, seen) = std::sync::mpsc::channel();
    cross_batch_red::edit(&f.w.d, "scratch", move |all| {
        let _ = out.send(all.clone());
    });
    let all = seen.recv().unwrap();
    assert_eq!(
        all.len(),
        1,
        "the first batch keeps its reproduced red: {all:?}"
    );
    let left = all[0].clone();
    assert!(f.w.d.store.ledger().unwrap().is_empty());
    (f, left)
}

/// Batch 2, of two other tasks, one of which makes `known_red` fail the same way.
fn second_tasks(f: &Fx) -> (TaskId, TaskId) {
    let three = f.w.task("three", &[("x/bad.red", "1")]);
    let four = f.w.task("four", &[("x/four.txt", "4")]);
    (three, four)
}

/// The second batch must search for its own cause: `three` goes back and nothing is ledgered.
fn does_not_count(f: &Fx) {
    let (three, four) = second_tasks(f);
    wait_for(
        "the good one to land and the bad one to go back",
        240,
        || f.w.landed(four) && f.w.sent_back(three).is_some(),
    );
    assert!(f.w.d.store.ledger().unwrap().is_empty());
    assert_eq!(f.fix_tasks(), 0);
}

#[test]
fn the_same_red_in_two_disjoint_batches_is_ledgered_as_base_red() {
    let (f, first) = first_batch();
    let (three, four) = second_tasks(&f);
    wait_for("the second batch to land", 240, || {
        f.w.landed(three) && f.w.landed(four)
    });
    let row =
        f.w.d
            .store
            .ledger()
            .unwrap()
            .into_iter()
            .find(|r| r.suite == "integration" && r.test == "known_red")
            .expect("a ledger entry");
    assert_eq!(row.source, "base");
    assert_eq!(row.first_base, first.base, "the older base: {row:?}");
    assert!(row.fix_task.is_some(), "{row:?}");
    let named = format!("red in batches #{} and #", first.batch);
    assert!(row.note.starts_with(&named), "{row:?}");
    assert_eq!(f.fix_tasks(), 1);
    // Excused in both: the first batch's record too.
    let reported = f.reported();
    assert_eq!(reported.len(), 2, "{reported:?}");
    assert!(
        reported
            .iter()
            .all(|r| r == &("red".into(), "excused".into())),
        "{reported:?}"
    );
}

#[test]
fn batches_sharing_a_task_do_not_count() {
    let (f, _) = first_batch();
    cross_batch_red::edit(&f.w.d, "scratch", |all| {
        all[0].members = (1..=100).collect();
    });
    does_not_count(&f);
}

#[test]
fn a_different_first_error_does_not_count() {
    let (f, first) = first_batch();
    cross_batch_red::edit(&f.w.d, "scratch", |all| {
        all[0].error = "another failure".into();
    });
    does_not_count(&f);
    let said = format!(
        "batch #{} has known_red red with another first error",
        first.batch
    );
    wait_for("the batch note to say so", 240, || {
        f.w.d
            .store
            .batches(Some("scratch"), 10)
            .unwrap()
            .iter()
            .any(|b| b.note.contains(&said))
    });
}

#[test]
fn bases_that_are_not_ancestors_do_not_count() {
    let (f, _) = first_batch();
    // A commit with no parent is in line with nothing.
    let orphan = sh(
        &f.w.s.repo,
        &["commit-tree", "HEAD^{tree}", "-m", "unrelated"],
    );
    let orphan = orphan.trim().to_string();
    assert!(!orphan.is_empty());
    cross_batch_red::edit(&f.w.d, "scratch", move |all| all[0].base = orphan);
    does_not_count(&f);
}

/// A base made on top of the base branch is in line with the other batch's, but it is the tree of
/// a batch that has not landed (#4902).
#[test]
fn a_base_the_base_branch_does_not_hold_does_not_count() {
    let (f, _) = first_batch();
    sh(&f.w.s.repo, &["fetch", "-q", "origin"]);
    let unlanded = sh(
        &f.w.s.repo,
        &[
            "commit-tree",
            "origin/main^{tree}",
            "-p",
            "origin/main",
            "-m",
            "unlanded",
        ],
    );
    let unlanded = unlanded.trim().to_string();
    cross_batch_red::edit(&f.w.d, "scratch", move |all| all[0].base = unlanded);
    does_not_count(&f);
}

/// The batch that saw the red first may still be searching: it is told once, and only when all
/// of its red was shown to be somebody else's.
#[test]
fn a_searching_batch_is_told_once_that_its_whole_red_is_not_its_own() {
    let (f, first) = first_batch();
    let red = |tests: &[&str]| {
        [(
            "integration".to_string(),
            tests.iter().map(|t| t.to_string()).collect::<Vec<_>>(),
        )]
        .into()
    };
    let take = |tests: &[&str]| cross_batch_red::take(&f.w.d, "scratch", first.batch, &red(tests));
    assert!(!take(&["known_red"]), "nothing has crossed it yet");
    cross_batch_red::edit(&f.w.d, "scratch", |all| all[0].crossed = true);
    assert!(!take(&["known_red", "other"]), "`other` is still its own");
    assert!(take(&["known_red"]));
    assert!(!take(&["known_red"]));
}
