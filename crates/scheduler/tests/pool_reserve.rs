// SPDX-License-Identifier: GPL-3.0-or-later

//! A waiting runner request sets its units aside for `pool_reserve_max_s` only (#1960).
//! The planner is pure: `now` is driven directly, nothing sleeps.

use mason_scheduler::{explain, Kind, Ledger, Needs, Rank};

const MIN: u64 = 60_000;

fn rank(started: u64, id: u64) -> Rank {
    Rank::new(false, 1, 1, started, id, false)
}

fn gha(units: u32) -> Needs {
    Needs::of(&[("gha", units)])
}

/// Pool of 18, 14 in use by others.
fn nearly_full() -> (Ledger, u64) {
    let mut l = Ledger::new();
    l.set_capacity("gha", 18, Kind::Pool);
    l.set_capacity("gha-macos", 4, Kind::Pool);
    let others = l.adopt(gha(14), "others", 0);
    l.set_pool_reserve_max(Some(10 * MIN));
    (l, others)
}

#[test]
fn a_smaller_request_passes_a_big_head_only_after_the_reservation_lapses() {
    let (mut l, others) = nearly_full();
    let head = l.submit(rank(1, 1), gha(8), "check #1624", 0);
    let small = l.submit(rank(2, 2), gha(4), "test step", 1);
    // Before the bound the head sets 8 aside: 4 free minus 8 reserved leaves nothing.
    let p = l.schedule(5 * MIN, None, None);
    assert!(p.grants.is_empty(), "{p:?}");
    assert_eq!(p.waits[&head].reserve_lapsed_ms, None);
    // After it the 4 fits in what is free and is granted; the head keeps its place.
    let p = l.schedule(11 * MIN, None, None);
    assert_eq!(p.grants, vec![small], "{p:?}");
    let w = &p.waits[&head];
    assert_eq!(w.reserve_lapsed_ms, Some(11 * MIN));
    assert_eq!(w.passed_by, 1);
    let text = explain(w, 11 * MIN);
    assert!(text.contains("reserving lapsed after 11 min"), "{text}");
    assert!(text.contains("passed by 1 smaller requests"), "{text}");
    // Others end: 14 + 4 held, then 14 freed leaves 14 free; the head is granted at once.
    l.release(others);
    let p = l.schedule(12 * MIN, None, None);
    assert_eq!(p.grants, vec![head], "{p:?}");
}

#[test]
fn a_flexible_head_is_granted_what_is_free_at_once() {
    let (mut l, _) = nearly_full();
    let head = l.submit(rank(1, 1), gha(8).flexible(), "check #1624", 0);
    let p = l.schedule(MIN, None, None);
    assert_eq!(p.grants, vec![head], "{p:?}");
    assert_eq!(p.flexed[&head]["gha"], 4);
}

#[test]
fn without_a_bound_the_reservation_holds() {
    let (mut l, _) = nearly_full();
    l.set_pool_reserve_max(None);
    l.submit(rank(1, 1), gha(8), "check", 0);
    l.submit(rank(2, 2), gha(4), "step", 1);
    let p = l.schedule(100 * MIN, None, None);
    assert!(p.grants.is_empty(), "{p:?}");
}

#[test]
fn a_debt_never_passes_a_waiting_request_of_work_even_after_the_reservation_lapses() {
    let (mut l, _) = nearly_full();
    l.set_capacity("gha-debt", 4, Kind::Pool);
    let head = l.submit(rank(1, 1), gha(8), "check #1624", 0);
    let debt = l.submit(
        rank(2, 2).debt(),
        Needs::of(&[("gha", 4), ("gha-debt", 4)]),
        "debt #9 (behind task work)",
        1,
    );
    let p = l.schedule(11 * MIN, None, None);
    assert!(p.grants.is_empty(), "the debt waits: {p:?}");
    assert_eq!(p.waits[&head].reserve_lapsed_ms, Some(11 * MIN));
    assert_eq!(p.waits[&head].passed_by, 0);
    assert!(p.waits.contains_key(&debt));
    // A request of work that fits in what is free still passes the lapsed head.
    let step = l.submit(rank(3, 3), gha(4), "test step", 2);
    let p = l.schedule(11 * MIN, None, None);
    assert_eq!(p.grants, vec![step], "{p:?}");
}

/// Pool of 8 kept full by eight 1-unit holders; returns the ledger and their ids.
fn full_of_singles() -> (Ledger, Vec<u64>) {
    let mut l = Ledger::new();
    l.set_capacity("gha", 8, Kind::Pool);
    let ids: Vec<u64> = (0..8).map(|_| l.adopt(gha(1), "single", 0)).collect();
    l.set_pool_reserve_max(Some(10 * MIN));
    (l, ids)
}

#[test]
fn a_four_unit_waiter_is_granted_after_its_lapse_and_second_bound() {
    let (mut l, ids) = full_of_singles();
    let big = l.submit(rank(1, 1), gha(4), "test step", 0);
    // Reserving: one unit frees, a 1-unit request waits behind the reservation.
    l.release(ids[0]);
    let s1 = l.submit(rank(2, 2), gha(1), "check", 1);
    let p = l.schedule(5 * MIN, None, None);
    assert!(p.grants.is_empty(), "{p:?}");
    // Lapsed: the single passes, the pool is full again.
    let p = l.schedule(11 * MIN, None, None);
    assert_eq!(p.grants, vec![s1], "{p:?}");
    assert_eq!(p.waits[&big].reserve_again_ms, None);
    // Reserving again after the second bound: a freed unit is not taken by a new single.
    l.release(ids[1]);
    let s2 = l.submit(rank(3, 3), gha(1), "check", 2);
    let p = l.schedule(21 * MIN, None, None);
    assert!(p.grants.is_empty(), "{p:?}");
    let w = &p.waits[&big];
    assert_eq!(w.reserve_lapsed_ms, None);
    assert_eq!(w.reserve_again_ms, Some(21 * MIN));
    assert!(explain(w, 21 * MIN).contains("reserving again"));
    // Units collect for it until 4 are free, then it is granted ahead of the single.
    for id in &ids[2..4] {
        l.release(*id);
    }
    l.release(s1);
    let p = l.schedule(22 * MIN, None, None);
    assert_eq!(p.grants, vec![big], "{p:?}");
    let _ = s2;
}

#[test]
fn the_waiter_alternates_so_smaller_requests_pass_again_later() {
    let (mut l, ids) = full_of_singles();
    let big = l.submit(rank(1, 1), gha(4), "test step", 0);
    l.release(ids[0]);
    let s = l.submit(rank(2, 2), gha(1), "check", 1);
    // Third period: lapsed again.
    let p = l.schedule(31 * MIN, None, None);
    assert_eq!(p.grants, vec![s], "{p:?}");
    assert_eq!(p.waits[&big].reserve_lapsed_ms, Some(31 * MIN));
}
