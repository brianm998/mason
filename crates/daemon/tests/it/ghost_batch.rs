// SPDX-License-Identifier: GPL-3.0-or-later

//! #2014: a batch row a dead daemon left unfinished is swept at start (paused project or not),
//! and the updater names only batches the landing state is running. No test here waits on time.

#![cfg(unix)]

use crate::support::lw::*;
use crate::support::*;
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
