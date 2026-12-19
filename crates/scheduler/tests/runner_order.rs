// SPDX-License-Identifier: GPL-3.0-or-later

//! The order of GitHub runner units (#1273): landing, then priority, then the task's start, debts last.
//! One rule for every queue.

use mason_scheduler::{explain, Kind, Ledger, Needs, Rank, WaitCause};

fn rank(steps: u32, priority: u8, started: u64, id: u64) -> Rank {
    Rank::new(false, steps, priority, started, id, false)
}

fn gha(units: u32) -> Needs {
    Needs::of(&[("gha", units)])
}

/// A pool of one unit that is taken, with four waiters that arrived in the order given.
fn granted_in_order(ranks: Vec<(&str, Rank)>) -> Vec<String> {
    let mut l = Ledger::new();
    l.set_capacity("gha", 1, Kind::Pool);
    let holder = l.adopt(gha(1), "other", 0);
    let ids: Vec<(u64, String)> = ranks
        .into_iter()
        .enumerate()
        .map(|(i, (name, r))| (l.submit(r, gha(1), name, 10 + i as u64), name.to_string()))
        .collect();
    let mut out = vec![];
    let mut held = holder;
    for step in 0..ids.len() as u64 {
        l.release(held);
        let p = l.schedule(1000 + step, None, None);
        assert_eq!(p.grants.len(), 1, "one unit frees, one is granted: {p:?}");
        held = p.grants[0];
        out.push(ids.iter().find(|(i, _)| *i == held).unwrap().1.clone());
    }
    out
}

#[test]
fn units_free_one_at_a_time_go_landing_then_by_priority_then_start_and_debt_last() {
    let got = granted_in_order(vec![
        ("debt", rank(0, 0, 2, 1).debt()),
        ("younger normal", rank(2, 2, 90, 3)),
        ("older normal", rank(2, 2, 10, 5)),
        ("high", rank(2, 1, 99, 6)),
        ("landing", rank(1, 3, 99, 4).landing()),
    ]);
    assert_eq!(
        got,
        ["landing", "high", "older normal", "younger normal", "debt"]
    );
}

#[test]
fn a_younger_check_does_not_pass_an_older_test_step() {
    // A check ranks in the develop class, after test steps; among them the older start goes first.
    let got = granted_in_order(vec![
        ("younger check", rank(3, 2, 20, 7).check()),
        ("older test step", rank(1, 2, 10, 8)),
    ]);
    assert_eq!(got, ["older test step", "younger check"]);
}

#[test]
fn a_test_step_goes_before_an_older_check_by_class() {
    let got = granted_in_order(vec![
        ("older check", rank(3, 2, 10, 8).check()),
        ("younger test step", rank(1, 2, 20, 7)),
    ]);
    assert_eq!(got, ["younger test step", "older check"]);
}

#[test]
fn an_older_task_goes_first_however_long_this_request_has_waited() {
    // The younger task's request was submitted first (it has waited longer); the older task
    // still goes first.
    let got = granted_in_order(vec![
        ("younger", rank(1, 2, 20, 1)),
        ("older", rank(5, 2, 10, 2)),
    ]);
    assert_eq!(got, ["older", "younger"]);
}

#[test]
fn two_checks_go_by_priority_then_by_the_earlier_start() {
    let got = granted_in_order(vec![
        ("low", rank(3, 3, 1, 1).check()),
        ("urgent", rank(3, 0, 2, 2).check()),
    ]);
    assert_eq!(got, ["urgent", "low"]);
    let got = granted_in_order(vec![
        ("later", rank(3, 2, 5, 5).check()),
        ("earlier", rank(3, 2, 4, 4).check()),
    ]);
    assert_eq!(got, ["earlier", "later"]);
}

#[test]
fn an_old_debt_waits_behind_a_newer_test_step_for_local_slots_too() {
    let mut l = Ledger::new();
    l.set_capacity("test-suite", 1, Kind::Machine);
    let holder = l.adopt(Needs::of(&[("test-suite", 1)]), "other", 0);
    let ts = Needs::of(&[("test-suite", 1)]);
    let debt = l.submit(rank(0, 0, 1, 1).debt(), ts.clone(), "old debt", 1);
    let step = l.submit(rank(2, 3, 500, 9), ts, "new test step", 500);
    l.release(holder);
    let p = l.schedule(1000, None, None);
    assert_eq!(p.grants, vec![step]);
    assert!(p.waits.contains_key(&debt));
}

#[test]
fn debts_together_hold_at_most_debt_units_and_a_second_waits() {
    let mut l = Ledger::new();
    l.set_capacity("gha", 16, Kind::Pool);
    l.set_capacity("gha-debt", 4, Kind::Pool);
    let both = Needs::of(&[("gha", 4), ("gha-debt", 4)]);
    let a = l.submit(rank(0, 0, 1, 1).debt(), both.clone(), "debt a", 1);
    let b = l.submit(rank(0, 0, 2, 2).debt(), both, "debt b", 2);
    let p = l.schedule(10, None, None);
    assert_eq!(p.grants, vec![a], "gha has room, the debt cap does not");
    assert_eq!(
        p.waits[&b].cause,
        WaitCause::Full {
            resource: "gha-debt".into()
        }
    );
    // A test step still gets the free units meanwhile.
    let step = l.submit(rank(2, 2, 3, 3), gha(8), "test step", 11);
    assert_eq!(l.schedule(11, None, None).grants, vec![step]);
    l.release(a);
    assert_eq!(l.schedule(12, None, None).grants, vec![b]);
}

#[test]
fn a_wait_says_who_is_ahead_with_priority_and_start() {
    let mut l = Ledger::new();
    l.set_capacity("gha", 1, Kind::Pool);
    l.adopt(gha(1), "other", 0);
    l.submit(rank(1, 1, 3_600_000, 1), gha(1), "#41 test", 1);
    let last = l.submit(rank(1, 2, 7_200_000, 2), gha(1), "#42 test", 2);
    let p = l.schedule(10_800_000, None, None);
    let text = explain(&p.waits[&last], 10_800_000);
    assert!(
        text.ends_with("; ahead: #41 high, started 2 h ago"),
        "{text}"
    );
}
