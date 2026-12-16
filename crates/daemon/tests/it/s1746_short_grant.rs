// SPDX-License-Identifier: GPL-3.0-or-later

//! #1972: a flexible lease granted one runner unit for a suite split four ways is not pushed:
//! the short grant is named, and the run starts once the broker gives the fewest runners that
//! can finish (two). Built on the real broker; no duration is asserted.

use crate::support::*;
use mason_daemon::remote::{short_grant_why, spec_for, units_for, Grant};
use std::time::Duration;

fn lease(
    d: &std::sync::Arc<mason_daemon::daemon::Daemon>,
    task: u64,
    needs: mason_scheduler::Needs,
) -> mason_daemon::sched::Lease {
    d.broker
        .acquire(
            mason_core::TaskId(task),
            &format!("#{task}"),
            mason_scheduler::Rank::new(false, 1, 0, task, task, false),
            needs,
            &|| true,
            &mut |_| {},
        )
        .expect("a lease")
}

#[test]
fn a_four_shard_suite_granted_one_unit_waits_and_starts_once_two_are_free() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    // Keep no gha units for landing (a248e3244e): with one of two kept, the flexible lease
    // waits on the gha-work pool forever. The short grant is what is checked here.
    d.broker.set_landing_units(0);
    d.broker.set_limit("gha", 2).unwrap();
    // No units kept for landing ([remote_runs] landing_units): this test is about how a split
    // run's units are granted and asked for again, and a kept unit would leave the work pool short.
    d.broker.set_landing_units(0);
    // Another task holds one of the two units; the suite's flexible lease gets the other.
    let other = lease(&d, 9, mason_scheduler::Needs::of(&[("gha", 1)]));
    let mine = lease(&d, 1, mason_scheduler::Needs::of(&[("gha", 4)]).flexible());
    assert_eq!(mine.granted_runners(), Some(1));
    let grant = Grant::of(mine);

    let mut sp = spec_for(
        "scratch",
        "t1r1",
        None,
        "true",
        Duration::from_secs(60),
        &[],
        "ubuntu-latest",
        "",
    );
    sp.shards = 4;
    sp.shards_wanted = 4;
    let why = short_grant_why(&sp, &grant).expect("one of four is short");
    assert!(
        why.contains("granted 1 of 4 runner units") && why.contains("at least 2"),
        "{why}"
    );

    // The other task finishes: two units are free, and the run asks for them and starts.
    drop(other);
    assert!(grant.ask_again(units_for("ubuntu-latest", 2), &|| None));
    assert_eq!(d.broker.used("gha"), 2);
    assert!(short_grant_why(&sp, &grant).is_none());
}
