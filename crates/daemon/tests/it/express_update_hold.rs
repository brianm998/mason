// SPDX-License-Identifier: GPL-3.0-or-later

//! #2955: automatic updates wait while express (a testing pause) is on, and go between batches.
//! The rules are pure, so a fake input drives them; nothing here waits for time to pass.

use mason_daemon::update_plan::*;

fn input(priority: Priority) -> DecideInput {
    DecideInput {
        priority,
        now_ms: 1_000_000_000,
        since_ms: 1_000_000_000,
        minute: 12 * 60,
        min_gap_s: 0,
        ..Default::default()
    }
}

fn busy() -> Cost {
    Cost {
        batches: 1,
        ..Default::default()
    }
}

#[test]
fn a_normal_or_ordinary_urgent_update_is_held_while_express_is_on() {
    let c = AutoCfg::default();
    for p in [Priority::Normal, Priority::Urgent, Priority::OffPeak] {
        let i = DecideInput {
            express: true,
            ..input(p)
        };
        match decide(&c, &i) {
            Verdict::Wait { for_what, .. } => {
                assert_eq!(for_what, EXPRESS_HELD);
                assert_eq!(
                    for_what,
                    "held: express on for mason until the queue is empty"
                );
            }
            v => panic!("{p:?}: {v:?}"),
        }
    }
}

#[test]
fn an_urgent_update_that_blocks_landing_goes_during_express() {
    let c = AutoCfg::default();
    let i = DecideInput {
        express: true,
        blocks_landing: true,
        ..input(Priority::Urgent)
    };
    assert!(matches!(decide(&c, &i), Verdict::Go(_)));
    // A blocking flag does not lift the hold for a normal update.
    let n = DecideInput {
        priority: Priority::Normal,
        ..i
    };
    assert!(matches!(decide(&c, &n), Verdict::Wait { .. }));
    assert!(blocks_landing_reason(&config_reason("bad key")));
    assert!(blocks_landing_reason(
        "#5 fixes a red base or a landing freeze"
    ));
    assert!(!blocks_landing_reason("urgent task #5 landed"));
}

#[test]
fn a_held_update_waits_for_the_batch_then_goes_before_the_next_forms() {
    let c = AutoCfg::default();
    let held = DecideInput {
        held_by_express: true,
        cost: busy(),
        ..input(Priority::Urgent)
    };
    match decide(&c, &held) {
        Verdict::Wait { for_what, .. } => assert!(for_what.contains("batch in flight")),
        v => panic!("{v:?}"),
    }
    let gap = DecideInput {
        cost: Cost::default(),
        ..held
    };
    assert!(matches!(decide(&c, &gap), Verdict::Go(_)));
}

#[test]
fn without_express_an_update_is_planned_as_before() {
    let c = AutoCfg::default();
    let i = DecideInput {
        cost: busy(),
        ..input(Priority::Urgent)
    };
    assert!(matches!(decide(&c, &i), Verdict::Go(_)));
}

#[test]
fn the_drain_waits_for_batches_during_express_but_not_for_update_now() {
    assert!(drain_waits_for_batches(true, true, false));
    assert!(!drain_waits_for_batches(true, false, false));
    assert!(!drain_waits_for_batches(false, true, false));
    assert!(!drain_waits_for_batches(true, true, true));
}
