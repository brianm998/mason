// SPDX-License-Identifier: GPL-3.0-or-later

//! #3011: a task whose own test step was skipped meets its tests for the first time in landing,
//! so it never shares a batch (a red blames it directly), and `verify = "after"` never lands it
//! alone on lint and a build. Paying the skip debt makes it an ordinary task again.
//!
//! Real git and the real coordinator, as in `landing_collect.rs`; no timing is asserted.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const WINDOW: &str = "window = \"20m\"\nmax_size = 5\n";

fn skip_test_step(w: &W, t: TaskId) -> u64 {
    w.d.store
        .add_debt(t.0, "scratch", "step:test", "skipped", "brian", false, 0)
        .unwrap()
}

fn batch_sets(w: &W) -> Vec<Vec<String>> {
    w.d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .into_iter()
        .map(|b| b.tasks.split(',').map(str::to_string).collect())
        .collect()
}

fn shares_a_batch(w: &W, a: TaskId, b: TaskId) -> bool {
    let (a, b) = (a.0.to_string(), b.0.to_string());
    batch_sets(w).iter().any(|s| s.contains(&a) && s.contains(&b))
}

/// Three tasks queued behind a task still moving, which is then cancelled: they form together.
fn queued_three(w: &W, skip_first: bool) -> [TaskId; 3] {
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let a = w.task_with("first", &[("a/one.txt", "1")], |w, t| {
        if skip_first {
            skip_test_step(w, t);
        }
    });
    let b = w.task("second", &[("b/two.txt", "2")]);
    let c = w.task("third", &[("c/three.txt", "3")]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("all three to queue behind the moving task", 60, || {
        w.d.landing().queued(pid).len() == 3
    });
    w.d.emit(EventKind::Canceled {
        task: other,
        delete_branch: true,
    })
    .unwrap();
    [a, b, c]
}

#[test]
fn a_task_with_a_skipped_test_step_lands_in_a_batch_of_one() {
    let w = world_full(WINDOW, &|_| String::new(), &[], "true", true);
    let [a, b, c] = queued_three(&w, true);
    for t in [a, b, c] {
        wait_state(&w.d, t, State::Landed, 300);
    }
    assert!(!shares_a_batch(&w, a, b) && !shares_a_batch(&w, a, c));
    assert!(shares_a_batch(&w, b, c), "{:?}", batch_sets(&w));
}

#[test]
fn a_skipped_test_step_does_not_qualify_to_land_alone_under_verify_after() {
    let toml = String::from(
        "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 5\nverify = \"after\"\n\
         [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n\
         [[tier]]\nname = \"lint\"\nsuites = [\"lint\"]\n"
    );
    let w = world_built(&toml, &[]);
    let t = w.task_with("skipped", &[("a/x.txt", "1")], |w, t| {
        skip_test_step(w, t);
    });
    wait_for("it to land", 300, || w.landed(t));
    let alone = w
        .d
        .store
        .batches(Some("scratch"), 50)
        .unwrap()
        .iter()
        .filter(|b| b.note.contains(mason_daemon::landing::LANDED_ALONE))
        .count();
    assert_eq!(alone, 0, "an untested task must go through the batch path");
}

#[test]
fn a_paid_skip_debt_lets_the_task_batch_again() {
    let w = world_full(WINDOW, &|_| String::new(), &[], "true", true);
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let mut debt = 0;
    let a = w.task_with("first", &[("a/one.txt", "1")], |w, t| {
        debt = skip_test_step(w, t);
    });
    let b = w.task("second", &[("b/two.txt", "2")]);
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("both to queue", 60, || w.d.landing().queued(pid).len() == 2);
    assert!(w.d.store.pay_debt(debt, 1, "tested").unwrap());
    w.d.emit(EventKind::Canceled {
        task: other,
        delete_branch: true,
    })
    .unwrap();
    wait_state(&w.d, a, State::Landed, 300);
    wait_state(&w.d, b, State::Landed, 300);
    assert!(shares_a_batch(&w, a, b), "{:?}", batch_sets(&w));
}
