// SPDX-License-Identifier: GPL-3.0-or-later

//! s4967: a landed task is no slot waiter. The first task filed has id 0, so a broker request
//! for no task (a landing's own runs, a schedule, `mason push`) must not be filed under it, and
//! the health facts list a slot wait only for a task that could be in line.

use crate::support;
use mason_core::*;
use mason_daemon::sched::{Lease, NO_TASK};
use mason_daemon::{health, Daemon};
use mason_scheduler::{Needs, Rank};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::thread::JoinHandle;
use support::*;

const SLOT: &str = "s4967-slot";

/// Queue a request of `task` for the taken slot; returns once it waits.
fn queue(d: &Arc<Daemon>, task: TaskId, gone: &Arc<AtomicBool>) -> JoinHandle<()> {
    let (d, gone) = (d.clone(), gone.clone());
    let (tx, rx) = channel();
    let h = std::thread::spawn(move || {
        let got: Result<Lease, _> = d.broker.acquire(
            task,
            "a waiting request",
            Rank::new(false, 0, 0, 2, 2, false),
            Needs::of(&[(SLOT, 1)]),
            &|| !gone.load(Ordering::SeqCst),
            &mut |_| {
                let _ = tx.send(());
            },
        );
        assert!(got.is_err(), "the slot is never free");
    });
    rx.recv().expect("the request waits");
    h
}

#[test]
fn a_landed_task_is_not_a_slot_waiter() {
    let s = Scratch::new(
        "test -f hello.txt",
        json!({"steps": {"explore": [explore_turn()], "develop": [develop_turn()]}}),
    );
    let d = s.start();
    let t = file_task(&d, "Lands");
    assert_eq!(t, TaskId(0), "the first task filed");
    wait_state(&d, t, State::Landed, 120);
    d.broker.declare(SLOT, 1);
    let Ok(_held) = d.broker.acquire(
        NO_TASK,
        "the holder",
        Rank::new(false, 0, 0, 1, 1, false),
        Needs::of(&[(SLOT, 1)]),
        &|| true,
        &mut |_| {},
    ) else {
        panic!("the free slot")
    };
    let slot_waiters = || {
        let x = health::gather(&d, mason_daemon::daemon::now_ms());
        x.slot_waits.iter().map(|w| w.0).collect::<Vec<_>>()
    };

    // A request for no task is nobody's wait: not task 0's.
    let gone = Arc::new(AtomicBool::new(false));
    let h = queue(&d, NO_TASK, &gone);
    assert!(d.broker.waits_snapshot().is_empty());
    assert!(d.broker.task_standing(t).queued.is_none());
    assert!(slot_waiters().is_empty());
    gone.store(true, Ordering::SeqCst);
    h.join().unwrap();

    // A wait still registered under the landed task is not reported either.
    let gone = Arc::new(AtomicBool::new(false));
    let h = queue(&d, t, &gone);
    assert!(d.broker.waits_snapshot().contains_key(&t));
    assert!(slot_waiters().is_empty());
    gone.store(true, Ordering::SeqCst);
    h.join().unwrap();
}
