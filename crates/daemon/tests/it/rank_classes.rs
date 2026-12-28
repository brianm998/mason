// SPDX-License-Identifier: GPL-3.0-or-later

//! #3121 (R5): work classes. The order for runners is release, landing, test, develop,
//! maintenance (`[order] classes`); the class sorts ahead of the tracker priority, so an urgent
//! request is first within its class and never across classes. Maintenance work keeps a
//! guaranteed minimum runner and is never promoted to the holding rank.
//!
//! The ledger is pure: time is driven by hand and nothing sleeps.

use mason_daemon::sched::parse_resource_cfg;
use mason_scheduler::{Class, ClassOrder, Kind, Ledger, Needs, Rank};

const MIN: u64 = 60_000;

fn gha(units: u32) -> Needs {
    Needs::of(&[("gha", units)])
}

/// A pool of `size` runner units, all held by someone else.
fn full_pool(size: u32) -> (Ledger, u64) {
    let mut l = Ledger::new();
    l.set_capacity("gha", size, Kind::Pool);
    let others = l.adopt(gha(size), "others", 0);
    (l, others)
}

fn granted_label(l: &Ledger, id: u64) -> bool {
    l.holds(id)
}

#[test]
fn a_test_step_outranks_a_develop_check_of_higher_priority() {
    let (mut l, others) = full_pool(1);
    // An urgent develop check that has waited longest, and a low-priority test step.
    let check = l.submit(
        Rank::new(false, 1, 0, 1, 1, false).check(),
        gha(1),
        "check #1",
        0,
    );
    let step = l.submit(
        Rank::new(false, 1, 3, 9, 2, false),
        gha(1),
        "test step #2",
        1,
    );
    assert_eq!(
        Rank::new(false, 1, 0, 1, 1, false).check().class(),
        Class::Develop
    );
    assert_eq!(Rank::new(false, 1, 3, 9, 2, false).class(), Class::Test);
    // The snapshot lists the waiters in the order they are granted.
    let order: Vec<u64> = l.snapshot().waiting.iter().map(|r| r.id).collect();
    assert_eq!(order, [step, check]);
    l.release(others);
    l.schedule(MIN, None, None);
    assert!(granted_label(&l, step), "the test step is granted first");
    assert!(!granted_label(&l, check));
    // Within the develop class the urgent check still goes first.
    let urgent = Rank::new(false, 1, 0, 50, 3, false).check();
    let normal = Rank::new(false, 1, 2, 10, 4, false).check();
    assert!(urgent < normal);
    // A repay task is test class: ahead of a develop check.
    assert!(Rank::new(false, 0, 0, 5, 5, false).debt() < normal);
}

#[test]
fn a_landing_batch_outranks_an_urgent_test_step() {
    let (mut l, others) = full_pool(1);
    let urgent_step = l.submit(
        Rank::new(false, 1, 0, 1, 1, false),
        gha(1),
        "urgent step",
        0,
    );
    let landing = l.submit(
        Rank::new(false, 1, 3, 99, 2, false).landing(),
        gha(1),
        "landing b1",
        1,
    );
    assert_eq!(
        Rank::new(false, 1, 3, 99, 2, false).landing().class(),
        Class::Landing
    );
    let order: Vec<u64> = l.snapshot().waiting.iter().map(|r| r.id).collect();
    assert_eq!(order, [landing, urgent_step]);
    l.release(others);
    l.schedule(MIN, None, None);
    assert!(granted_label(&l, landing));
    assert!(!granted_label(&l, urgent_step));
    // A release workflow goes ahead of a landing.
    let release = Rank::new(false, 1, 3, 99, 3, false).release();
    assert!(release < Rank::new(false, 1, 0, 1, 4, false).landing());
    // A request holding a slot is promoted after the landing class, ahead of test work.
    let held = Rank::new(false, 1, 3, 99, 5, false).check().holding();
    assert!(Rank::new(false, 1, 3, 99, 6, false).landing() < held);
    assert!(held < Rank::new(false, 1, 0, 1, 7, false));
}

#[test]
fn maintenance_work_keeps_its_minimum_unit_and_is_never_promoted() {
    let (mut l, others) = full_pool(4);
    l.release(others);
    // Four units are free: two test steps hold three of them, so the pool is nearly full.
    let steps: Vec<u64> = (0..3)
        .map(|i| {
            l.submit(
                Rank::new(false, 1, 2, i, i + 1, false),
                gha(1),
                &format!("step {i}"),
                0,
            )
        })
        .collect();
    l.schedule(MIN, None, None);
    assert!(steps.iter().all(|s| l.holds(*s)));
    // A coverage map (maintenance) and more test steps queue for what is left.
    let map = l.submit(
        Rank::new(false, 100, 3, 1, 50, false).maintenance(),
        gha(1),
        "coverage map",
        MIN,
    );
    // Promotion to the holding rank does not move maintenance work.
    let promoted = Rank::new(false, 100, 3, 1, 50, false)
        .maintenance()
        .holding();
    assert_eq!(promoted.class(), Class::Maintenance);
    assert!(!promoted.is_debt());
    assert!(
        promoted > Rank::new(false, 1, 3, 99, 9, false).check(),
        "never promoted above develop work"
    );
    l.rerank(map, promoted);
    // With no maintenance holder, the one free unit goes to the map even though
    // a test step queued before it: the minimum is guaranteed.
    let step_late = l.submit(
        Rank::new(false, 1, 0, 2, 60, false),
        gha(1),
        "late step",
        MIN,
    );
    l.schedule(2 * MIN, None, None);
    assert!(l.holds(map), "maintenance keeps its minimum unit");
    assert!(!l.holds(step_late));
    // Once it holds its minimum, further maintenance work queues behind test work.
    let map2 = l.submit(
        Rank::new(false, 100, 3, 1, 51, false).maintenance(),
        gha(1),
        "exit map",
        2 * MIN,
    );
    l.release(steps[0]);
    l.schedule(3 * MIN, None, None);
    assert!(l.holds(step_late), "test work takes the unit first");
    assert!(!l.holds(map2));
    // The minimum is configurable: with 0, maintenance has no guarantee.
    let (mut z, others) = full_pool(1);
    z.set_maintenance_min(0);
    let m = z.submit(
        Rank::new(false, 1, 3, 1, 1, false).maintenance(),
        gha(1),
        "map",
        0,
    );
    let s = z.submit(Rank::new(false, 1, 3, 2, 2, false), gha(1), "step", 0);
    z.release(others);
    z.schedule(MIN, None, None);
    assert!(z.holds(s) && !z.holds(m));
    // The config reads the minimum.
    let cfg = parse_resource_cfg("[order]\nmaintenance_min = 2\n").unwrap();
    assert_eq!(cfg.maintenance_min, Some(2));
}

#[test]
fn the_class_order_follows_the_config() {
    let cfg = parse_resource_cfg("[order]\nclasses = [\"develop\", \"test\"]\n").unwrap();
    let order = cfg.class_order;
    // Named classes first, the rest in the default order.
    assert_eq!(
        order.classes(),
        [
            Class::Develop,
            Class::Test,
            Class::Release,
            Class::Landing,
            Class::Maintenance
        ]
    );
    assert_eq!(ClassOrder::default().classes(), Class::ALL);
    assert!(parse_resource_cfg("[order]\nclasses = [\"nope\"]\n").is_err());
    assert!(parse_resource_cfg("[order]\nclasses = [\"test\", \"test\"]\n").is_err());

    let (mut l, others) = full_pool(1);
    l.set_class_order(order);
    let step = l.submit(Rank::new(false, 1, 0, 1, 1, false), gha(1), "test step", 0);
    let check = l.submit(
        Rank::new(false, 1, 3, 9, 2, false).check(),
        gha(1),
        "check",
        1,
    );
    let waiting: Vec<u64> = l.snapshot().waiting.iter().map(|r| r.id).collect();
    assert_eq!(waiting, [check, step], "develop now goes first");
    l.release(others);
    l.schedule(MIN, None, None);
    assert!(l.holds(check) && !l.holds(step));
}
