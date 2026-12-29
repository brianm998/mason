// SPDX-License-Identifier: GPL-3.0-or-later

//! #3130: tasks whose own test step was skipped batch with each other, never with a tested task;
//! a landing-only testing-pause debt does not make a task untested; the "not landed alone" line
//! is logged once per task and head.
//!
//! Real git and the real coordinator, as in `landing_untested_alone.rs`; no timing is asserted.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const WINDOW: &str = "window = \"20m\"\nmax_size = 5\n";

fn add_debt(w: &W, t: TaskId, scope: &str, reason: &str) -> u64 {
    w.d.store
        .add_debt(t.0, "scratch", scope, reason, "brian", false, 0)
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
    batch_sets(w)
        .iter()
        .any(|s| s.contains(&a) && s.contains(&b))
}

/// Queue the tasks behind a task still moving, then cancel it: they form together.
fn release(w: &W, n: usize, other: TaskId) {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("all tasks to queue behind the moving task", 60, || {
        w.d.landing().queued(pid).len() == n
    });
    w.d.emit(EventKind::Canceled {
        task: other,
        delete_branch: true,
    })
    .unwrap();
}

#[test]
fn untested_tasks_form_one_batch_together() {
    let w = world_collecting_tested(WINDOW);
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let a = w.task_with("first", &[("a/one.txt", "1")], |w, t| {
        add_debt(w, t, "step:test", "skipped");
    });
    let b = w.task_with("second", &[("b/two.txt", "2")], |w, t| {
        add_debt(w, t, "step:test", "skipped");
    });
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for(
        "both entry checks to pass before releasing the batch",
        180,
        || {
            [a, b].iter().all(|t| {
                mason_daemon::entry_check::queue_status(&w.d, pid, *t)
                    == Some(mason_daemon::entry_check::PASSED)
            })
        },
    );
    release(&w, 2, other);
    wait_state(&w.d, a, State::Landed, 300);
    wait_state(&w.d, b, State::Landed, 300);
    assert!(shares_a_batch(&w, a, b), "{:?}", batch_sets(&w));
}

#[test]
fn an_untested_task_is_never_batched_with_a_tested_one() {
    let w = world_collecting_tested(WINDOW);
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let a = w.task_with("first", &[("a/one.txt", "1")], |w, t| {
        add_debt(w, t, "step:test", "skipped");
    });
    let b = w.task("second", &[("b/two.txt", "2")]);
    let c = w.task("third", &[("c/three.txt", "3")]);
    release(&w, 3, other);
    for t in [a, b, c] {
        wait_state(&w.d, t, State::Landed, 300);
    }
    assert!(!shares_a_batch(&w, a, b) && !shares_a_batch(&w, a, c));
    assert!(shares_a_batch(&w, b, c), "{:?}", batch_sets(&w));
}

#[test]
fn a_landing_only_pause_debt_does_not_make_a_task_untested() {
    let w = world_collecting_tested(WINDOW);
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let a = w.task_with("first", &[("a/one.txt", "1")], |w, t| {
        add_debt(w, t, "tests:all", "testing pause #1 (landing)");
    });
    let b = w.task("second", &[("b/two.txt", "2")]);
    release(&w, 2, other);
    wait_state(&w.d, a, State::Landed, 300);
    wait_state(&w.d, b, State::Landed, 300);
    assert!(shares_a_batch(&w, a, b), "{:?}", batch_sets(&w));
}

#[test]
fn the_not_landed_alone_line_is_logged_once_per_head() {
    let w = world_collecting_tested(WINDOW);
    let d = &w.d;
    assert!(mason_daemon::landing::not_alone_first(d, 7, "aaa"));
    assert!(!mason_daemon::landing::not_alone_first(d, 7, "aaa"));
    assert!(mason_daemon::landing::not_alone_first(d, 7, "bbb"));
    assert!(mason_daemon::landing::not_alone_first(d, 8, "aaa"));
}
