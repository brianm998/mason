// SPDX-License-Identifier: GPL-3.0-or-later

//! #3025: a task a landing batch sent back is iffy when it returns (a batch takes one such task),
//! and a task with a skipped test step is never. Real store and coordinator; no timing asserted.

use crate::support;
use mason_core::*;
use mason_landing::plan::Risk;
use support::lw::*;
use support::*;

#[test]
fn a_task_sent_back_once_is_iffy_on_its_return() {
    let w = world_collecting_tested("window = \"20m\"\nmax_size = 5\n");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let files = std::collections::BTreeSet::new();
    let t = TaskId(4242);
    assert_eq!(
        mason_daemon::landing::risk_of(&w.d, pid, t, &files),
        Risk::Maybe
    );
    let b = w.d.store.add_batch("scratch", "4242,4243", 1).unwrap();
    w.d.store
        .set_batch(b, "parked", "4243", "4242", "red", "", true, 2)
        .unwrap();
    assert_eq!(
        mason_daemon::landing::risk_of(&w.d, pid, t, &files),
        Risk::Iffy
    );
    assert_eq!(
        mason_daemon::landing::risk_of(&w.d, pid, TaskId(4243), &files),
        Risk::Maybe
    );
}
