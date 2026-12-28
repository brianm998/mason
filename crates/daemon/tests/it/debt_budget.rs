// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! #3301: the debt budget keeps a share of the local `compile` slots for repay runs while they
//! wait, however much task work is queued. The slots are four, the share a quarter, so one slot
//! is reserved. State is polled; nothing here checks how long anything took. The repay run is
//! requested straight from the broker at the rank `repay_job` gives it (a repay task's test
//! step, marked as repay work); the full task path is proved in `debt_auto_repay` and
//! `debt_repay_task`.

use crate::support;
use mason_core::*;
use mason_landing::git;
use mason_scheduler::{Needs, Rank, COMPILE};
use serde_json::json;
use std::sync::mpsc;
use support::*;

const DEF: &str = r#"schema = 1
start = "develop"

[resource.compile]
count = 1

[step.develop]
type = "agent"
category = "developing"
next = "test"

[step.test]
type = "test"
category = "testing"
suites = ["checks"]
uses = { compile = 1 }
on_red = "develop"
max_rounds = 4
next = "land"

[step.land]
type = "landing"
category = "landing"

[suite.checks]
command = "sh checks.sh"
parser = "tap"
min_tests = 1
level = "unit"
"#;

fn task_rank(id: u64) -> Rank {
    Rank::new(false, 1, 2, id, id, false)
}

#[test]
fn repay_tasks_run_while_the_queue_is_full() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    s.push_files(
        &[
            (".mason/mason.toml", DEF),
            ("checks.sh", "echo 1..1\necho 'ok 1 - a'\n"),
        ],
        "setup",
    );
    let d = s.start_with(|c| {
        c.debt_interval = std::time::Duration::ZERO;
        c.debt_pay = mason_daemon::config::DebtPay::Repay;
        c.repay_after = std::time::Duration::ZERO;
    });
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    // An old debt whose task landed: it gets a repay task.
    let pid = d.project_id_by_name("scratch").unwrap();
    let p = d.project(pid).unwrap();
    let tip = git::run(&p.path, &["rev-parse", &p.base_ref()])
        .unwrap()
        .trim()
        .to_string();
    let debt = d
        .store
        .add_debt(1, "scratch", "suite:checks", "owed", "brian", false, 0)
        .unwrap();
    d.store.set_debt_landed(debt, &tip).unwrap();
    let filed = mason_daemon::repay::file_due(&d);
    assert_eq!(filed.len(), 1, "{filed:?}");

    // Four slots, a quarter of them for debt.
    d.broker.set_limit(COMPILE, 4).unwrap();
    d.broker.set_debt_share(Some(25));
    // A run that holds its slot until its `done` sender is dropped or sent to.
    let acquire = |id: u64, repay: bool| {
        let b = d.broker.clone();
        let (placed_tx, placed_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let rank = if repay {
            task_rank(id).repaying()
        } else {
            task_rank(id)
        };
        std::thread::spawn(move || {
            let lease = b
                .acquire(
                    TaskId(id),
                    "work",
                    rank,
                    Needs::of(&[(COMPILE, 1)]),
                    &|| true,
                    &mut |_| {},
                )
                .unwrap();
            placed_tx.send(()).unwrap();
            let _ = done_rx.recv();
            drop(lease);
        });
        (placed_rx, done_tx)
    };
    // Four task runs fill every slot.
    let mut running: Vec<_> = (10..14).map(|i| acquire(i, false)).collect();
    for (placed, _) in &running {
        placed
            .recv_timeout(std::time::Duration::from_secs(60))
            .unwrap();
    }
    // Two more tasks queue, then a repay run: all wait for a slot.
    let queued: Vec<_> = (14..16).map(|i| acquire(i, false)).collect();
    let repay = acquire(100, true);
    wait_for("task work and the repay run queued", 60, || {
        let q = d.broker.debt_queue();
        q.task_waiting == 2 && q.owed_waiting == 1
    });
    // One slot comes free. The queued tasks rank ahead of the repay run, yet the slot is the
    // one kept for debt work: the repay run is placed, the tasks keep waiting.
    drop(running.remove(0).1);
    repay
        .0
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the repay run is placed within the reserved share");
    let q = d.broker.debt_queue();
    assert_eq!(q.task_waiting, 2, "{q:?}");
    assert_eq!(q.free, 0, "{q:?}");
    drop((running, queued, repay));
}
