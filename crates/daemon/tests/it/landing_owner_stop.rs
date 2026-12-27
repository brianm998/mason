// SPDX-License-Identifier: GPL-3.0-or-later

//! #2536: a batch's wait for a runner unit ends when the owner presses Land now or Force on a
//! member, without the unit being granted. The wait is made the way `landing::Runner::hold`
//! makes it: ranked as the batch, with `BatchOwner::alive` as the liveness check.
//! Nothing here asserts a duration; each step waits for the state it names.

use crate::gha_hop::{hold, world, ON};
use crate::support::*;
use mason_core::TaskId;
use mason_daemon::remote::BatchOwner;
use mason_daemon::Daemon;
use mason_scheduler::{Needs, Rank};
use std::sync::Arc;

const T: u64 = 5;

fn owner() -> BatchOwner {
    BatchOwner {
        task: TaskId(T),
        rank: Rank::new(false, 3, 2, T, T, false),
        tasks: vec![TaskId(T)],
        runs: vec![],
        watch: true,
        project: "scratch".into(),
        kept: Default::default(),
    }
}

/// The batch's request for a runner unit, on a thread; its answer says whether it was granted.
fn wait(d: &Arc<Daemon>) -> std::sync::mpsc::Receiver<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    let d = d.clone();
    std::thread::spawn(move || {
        let o = owner();
        let r = d.broker.acquire(
            TaskId(T),
            "batch #1",
            o.rank,
            Needs::of(&[("gha", 1)]),
            &|| o.alive(&d),
            &mut |_| {},
        );
        let _ = tx.send(r.is_ok());
    });
    rx
}

fn ends_on(flag: &str) {
    let (_s, d) = world(ON);
    let _full = hold(&d, "gha", 901);
    let rx = wait(&d);
    wait_for("the request to queue", 60, || {
        d.broker.snapshot().to_string().contains("batch #1")
    });
    assert!(rx.try_recv().is_err(), "it waits while nothing is pressed");
    let now = mason_daemon::daemon::now_ms();
    if flag == "force" {
        let dir = d.task_dir(TaskId(T));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("change.json"), r#"{"head":"abc"}"#).unwrap();
        d.store
            .set_force_flag(T, "brian", "abc", now, now + 3_600_000)
            .unwrap();
    } else {
        d.store
            .set_landing_flag(T, flag, "brian", now, None, None)
            .unwrap();
    }
    let granted = rx
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("the wait ends");
    assert!(!granted, "ended without a grant");
}

#[test]
fn land_now_ends_the_wait_without_a_grant() {
    ends_on(mason_daemon::suites::LAND_NOW_RUNNING);
}

#[test]
fn force_ends_the_wait_without_a_grant() {
    ends_on("force");
}

#[test]
fn without_a_flag_the_wait_goes_on() {
    let (_s, d) = world(ON);
    let _full = hold(&d, "gha", 901);
    let rx = wait(&d);
    wait_for("the request to queue", 60, || {
        d.broker.snapshot().to_string().contains("batch #1")
    });
    d.store
        .set_landing_flag(
            T,
            "now",
            "brian",
            mason_daemon::daemon::now_ms(),
            None,
            None,
        )
        .unwrap();
    assert!(rx.recv_timeout(std::time::Duration::from_secs(3)).is_err());
}
