// SPDX-License-Identifier: GPL-3.0-or-later

//! #3168: a batch whose members all skipped testing ignores `difficult_max` and the hotspot and
//! meaning-overlap rule and fills up to `max_size`; a tested difficult task keeps the cap.
//!
//! Real git and the real coordinator, as in `landing_untested_batch.rs`; no timing is asserted.

use crate::support;
use mason_core::*;
use support::lw::*;
use support::*;

const CFG: &str = "window = \"20m\"\nmax_size = 6\n[plan]\ndifficult_max = 3\nhotspots = [\"hot/**\"]\n";

fn skip(w: &W, t: TaskId) {
    w.d.store
        .add_debt(t.0, "scratch", "step:test", "skipped", "brian", false, 0)
        .unwrap();
}

fn batch_sets(w: &W) -> Vec<Vec<String>> {
    w.d.store
        .batches(Some("scratch"), 100)
        .unwrap()
        .into_iter()
        .map(|b| b.tasks.split(',').map(str::to_string).collect())
        .collect()
}

fn release(w: &W, n: usize, other: TaskId) {
    let pid = w.d.project_id_by_name("scratch").unwrap();
    wait_for("all tasks to queue behind the moving task", 120, || {
        w.d.landing().queued(pid).len() == n
    });
    w.d.emit(EventKind::Canceled {
        task: other,
        delete_branch: true,
    })
    .unwrap();
}

#[test]
fn seventeen_untested_hotspot_tasks_form_batches_of_max_size() {
    let w = world_collecting_tested(CFG);
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let tasks: Vec<TaskId> = (0..17)
        .map(|i| {
            w.task_with(
                &format!("hot {i}"),
                &[(&format!("hot/f{i}.txt"), "x")],
                skip,
            )
        })
        .collect();
    // The queue is full at 6 and forms at once, so the count is not waited for.
    w.d.emit(EventKind::Canceled {
        task: other,
        delete_branch: true,
    })
    .unwrap();
    for t in &tasks {
        wait_state(&w.d, *t, State::Landed, 600);
    }
    let sets = batch_sets(&w);
    assert!(sets.iter().all(|s| s.len() <= 6), "{sets:?}");
    assert!(sets.iter().any(|s| s.len() == 6), "{sets:?}");
    assert!(sets.len() < 17, "{sets:?}");
}

#[test]
fn an_untested_batch_drops_a_member_whose_merge_conflicts_and_lands_the_rest() {
    let w = world_collecting_tested(CFG);
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let a = w.task_with("a", &[("hot/shared.txt", "a\n")], skip);
    let b = w.task_with("b", &[("hot/shared.txt", "b\n")], skip);
    let rest: Vec<TaskId> = (0..3)
        .map(|i| {
            w.task_with(
                &format!("r{i}"),
                &[(&format!("hot/r{i}.txt"), "x")],
                skip,
            )
        })
        .collect();
    release(&w, 5, other);
    for t in &rest {
        wait_state(&w.d, *t, State::Landed, 600);
    }
    wait_for("one of the conflicting pair to land", 600, || {
        [a, b]
            .iter()
            .any(|t| state_of(&w.d, *t) == State::Landed)
    });
}

#[test]
fn a_tested_difficult_task_still_keeps_the_difficult_cap() {
    let w = world_collecting_tested(CFG);
    let other = file_task_as(&w.d, "later", "x", true, TrustSource::Owner, false);
    let tasks: Vec<TaskId> = (0..5)
        .map(|i| w.task(&format!("hot {i}"), &[(&format!("hot/f{i}.txt"), "x")]))
        .collect();
    release(&w, 5, other);
    for t in &tasks {
        wait_state(&w.d, *t, State::Landed, 600);
    }
    let sets = batch_sets(&w);
    assert!(sets.iter().all(|s| s.len() <= 3), "{sets:?}");
}
