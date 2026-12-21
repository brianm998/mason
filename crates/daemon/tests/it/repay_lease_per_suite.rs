// SPDX-License-Identifier: GPL-3.0-or-later

//! #3391: a payment (a repay task's run, a debt, a ledger re-run) holds the runner units of the
//! suite that is running, not of its first suite. The payment gives its lease back between
//! suites and asks again for the next suite's units, in the same rank. These tests assert on the
//! broker's `used` counts and holders, never on a duration. What they do not run: a payment
//! against a fake GitHub (the loop in `suites/debts.rs` and `suites/evidence.rs` is covered by
//! the broker behaviour it relies on here).

use crate::gha_hop::{world, ON};
use mason_core::TaskId;
use mason_scheduler::{Needs, Rank};
use std::sync::Arc;

fn take(d: &Arc<mason_daemon::Daemon>, task: u64, units: u32) -> mason_daemon::sched::Lease {
    d.broker
        .acquire(
            TaskId(task),
            &format!("debt #{task} (as task work)"),
            Rank::new(false, 3, 2, task, task, false),
            Needs::of(&[("gha", units)]),
            &|| true,
            &mut |_| {},
        )
        .expect("granted")
}

#[test]
fn a_payment_holds_each_suites_own_units_and_frees_the_rest() {
    let (_s, d) = world(ON);
    d.broker.set_limit("gha", 20).unwrap();
    // The payment's first suite is sharded 8 ways.
    let first = take(&d, 3304, 8);
    assert_eq!(d.broker.used("gha"), 8);
    // It ends: the units go back, and the one-job suite asks for one.
    drop(first);
    assert_eq!(d.broker.used("gha"), 0);
    let second = take(&d, 3304, 1);
    assert_eq!(d.broker.used("gha"), 1);
    // Another task's 4-unit request is granted meanwhile, beside the payment's one unit.
    let other = take(&d, 4000, 4);
    assert_eq!(d.broker.used("gha"), 5);
    drop(other);
    drop(second);
    assert_eq!(d.broker.used("gha"), 0);
}

#[test]
fn a_ledger_re_run_between_suites_holds_only_the_running_suites_units() {
    let (_s, d) = world(ON);
    d.broker.set_limit("gha", 12).unwrap();
    let sharded = take(&d, 3305, 8);
    drop(sharded);
    let one_job = take(&d, 3305, 1);
    let other = take(&d, 4001, 4);
    assert_eq!(d.broker.used("gha"), 5);
    drop((one_job, other));
}
