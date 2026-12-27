// SPDX-License-Identifier: GPL-3.0-or-later

//! #2014: a batch row a dead daemon left unfinished is swept at start (paused project or not),
//! and the updater names only batches the landing state is running. No test here waits on time.

#![cfg(unix)]

use crate::support::lw::*;
use mason_daemon::{landing, update};

const LANDING: &str = "window = \"0s\"\n[[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";

#[test]
fn an_unfinished_row_with_no_running_batch_is_not_waited_for() {
    let w = world(LANDING, &[]);
    let id = w.d.store.add_batch("scratch", "1,2", 1_000).unwrap();
    w.d.store
        .set_batch(id, "verifying", "", "", "", "", false, 2_000)
        .unwrap();
    assert!(update::running_batch_lines(&w.d).is_empty());
    // The row is still unfinished in the store until the start sweep (or a coordinator) ends it.
    assert!(w.d.store.batch(id).unwrap().unwrap().finished_at.is_none());
}

#[test]
fn the_start_sweep_abandons_unfinished_batches_without_any_task_landing() {
    let w = world(LANDING, &[]);
    let id = w.d.store.add_batch("scratch", "1,2", 1_000).unwrap();
    w.d.store
        .set_batch(id, "verifying", "", "", "", "", false, 2_000)
        .unwrap();
    // No task was submitted to land: no coordinator exists for the project.
    assert!(w
        .d
        .landing()
        .queued(w.d.project_id_by_name("scratch").unwrap())
        .is_empty());
    landing::abandon_left_behind(&w.d);
    let b = w.d.store.batch(id).unwrap().unwrap();
    assert!(b.finished_at.is_some(), "{b:?}");
    assert_eq!(b.phase, "abandoned");
}

#[test]
fn a_batch_formed_by_this_daemon_is_not_abandoned_by_the_start_sweep() {
    let w = world(LANDING, &[]);
    // A recovered land step's coordinator can form a batch before the sweep reaches its
    // project: the row is as new as the daemon, or newer.
    let ids = [w.d.started_ms, w.d.started_ms + 1]
        .map(|at| w.d.store.add_batch("scratch", "1,2", at).unwrap());
    landing::abandon_left_behind(&w.d);
    for id in ids {
        let b = w.d.store.batch(id).unwrap().unwrap();
        assert!(b.finished_at.is_none(), "{b:?}");
        assert_eq!(b.phase, "forming");
    }
}

#[test]
fn a_verifying_batch_with_a_resume_record_is_left_for_the_reopen_decision() {
    let w = world(LANDING, &[]);
    let id = w.d.store.add_batch("scratch", "1,2", 1_000).unwrap();
    w.d.store
        .set_batch(id, "verifying", "", "", "", "", false, 2_000)
        .unwrap();
    w.d.store
        .put_batch_resume(id, "scratch", "1:aa,2:bb", "base", 1, 2_000)
        .unwrap();
    landing::abandon_left_behind(&w.d);
    let b = w.d.store.batch(id).unwrap().unwrap();
    assert!(b.finished_at.is_none(), "{b:?}");
    assert_eq!(b.phase, "verifying");
}
