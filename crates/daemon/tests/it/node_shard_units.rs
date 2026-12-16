// SPDX-License-Identifier: GPL-3.0-or-later

//! A split check runs several shards on a node at once, and each shard is a job of the node: it
//! holds a node unit for each shard that runs at once, as many as the broker has free, instead
//! of one unit for all of them (2026-12-16: three such checks read as 3 of 8 units in use while
//! the node ran 24 jobs and hit memory pressure). Nothing here waits on a clock: the units are
//! taken without waiting, so each step asks and reads what it was given.

use crate::gha_hop::{hold, world, NID, ON};

#[test]
fn a_check_holds_a_node_unit_for_each_shard_it_runs_at_once_up_to_what_is_free() {
    let (_s, d) = world(ON);
    let res = mason_daemon::nodes::resource(NID);
    d.broker.set_pool_units(&res, 4);
    let take = |want: u32| {
        mason_daemon::remote::take_node_units_up_to(
            &d,
            "scratch",
            Some(mason_core::TaskId(7)),
            &res,
            want,
            "#7 check (its shards on the node)",
        )
    };

    // The check's own unit is held; the width asked for 3 more and the broker has 3 free.
    let own = hold(&d, &res, 7);
    let extra = take(3).expect("three free units");
    assert_eq!(extra.count_of(&res), 3);
    assert_eq!(d.broker.used(&res), 4);
    // Nothing is left: no more are taken, and none are waited for.
    assert!(take(2).is_none());
    assert_eq!(d.broker.used(&res), 4);
    drop(extra);
    assert_eq!(d.broker.used(&res), 1);

    // Only one is free beside another request's: the check is given that one, not the width.
    let other = hold(&d, &res, 8);
    let some = take(3).expect("two units are free");
    assert_eq!(some.count_of(&res), 2);
    drop(some);
    drop(other);
    drop(own);
    assert_eq!(d.broker.used(&res), 0);
}
