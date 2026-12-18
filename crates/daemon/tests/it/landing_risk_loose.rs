// SPDX-License-Identifier: GPL-3.0-or-later

//! #3135: a park counts for a task's risk only at the head it waits with now, and a batch led by a
//! clean task may take one difficult task. Real store; no timing asserted.

use crate::support;
use mason_core::*;
use mason_landing::plan::{form_batch_d, Candidate, Formation, Risk};
use std::time::Duration;
use support::lw::*;

fn set_head(w: &W, t: TaskId, head: &str) {
    let dir = w.d.task_dir(t);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("change.json"), format!("{{\"head\":\"{head}\"}}")).unwrap();
}

#[test]
fn a_park_at_an_old_head_does_not_make_a_task_iffy() {
    let w = world_collecting_tested("window = \"1s\"\nmax_size = 5\n");
    let pid = w.d.project_id_by_name("scratch").unwrap();
    let files = std::collections::BTreeSet::new();
    let t = TaskId(5151);
    let b = w.d.store.add_batch("scratch", "5151,5152", 1).unwrap();
    w.d.store
        .set_batch(b, "parked", "5152", "5151", "red", "", true, 2)
        .unwrap();
    w.d.store
        .put_batch_resume(b, "scratch", "5151:aaa,5152:ccc", "base", 0, 1)
        .unwrap();
    // The task was sent back at `aaa` and has since been submitted again at `bbb`.
    set_head(&w, t, "bbb");
    assert_eq!(
        mason_daemon::landing::risk_of(&w.d, pid, t, &files),
        Risk::Maybe
    );
    // At the head it was parked at, it is still iffy.
    set_head(&w, t, "aaa");
    assert_eq!(
        mason_daemon::landing::risk_of(&w.d, pid, t, &files),
        Risk::Iffy
    );
}

#[test]
fn a_clean_led_batch_takes_one_difficult_task() {
    let cand = |id: u64, difficult: bool| Candidate {
        id,
        rank: id,
        difficult,
        ..Default::default()
    };
    let w = vec![cand(1, false), cand(2, true), cand(3, true), cand(4, false)];
    match form_batch_d(&w, 0, Duration::ZERO, 32, 0, 3) {
        Formation::Form(t) => assert_eq!(t, vec![1, 2, 4]),
        _ => panic!("a batch should form"),
    }
}
