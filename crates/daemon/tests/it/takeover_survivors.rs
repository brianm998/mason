// SPDX-License-Identifier: GPL-3.0-or-later

//! #2090: a takeover does not wait for checks and suites whose run survives a restart, and its
//! drain does not hold new ones at the door.

use mason_daemon::landing::Landing;
use mason_daemon::livework::Live;
use mason_daemon::update::run_survives;

#[test]
fn a_github_check_and_a_node_suite_are_not_waited_for() {
    let live = Live::default();
    live.enter_check(1, 1, "unit", 0);
    live.begin_check(1, 1, "GitHub", 10);
    live.begin_suite(2, 1, "unit", "marmot", 10);
    let running = live.running();
    assert_eq!(running.len(), 2);
    assert!(running.iter().all(run_survives));
}

#[test]
fn a_run_with_no_place_is_still_waited_for() {
    let live = Live::default();
    live.begin_suite(3, 1, "unit", "", 10);
    assert!(!live.running().iter().any(run_survives));
}

#[test]
fn a_new_check_is_not_held_at_the_door_while_a_drain_waits_for_a_batch() {
    let l = Landing::default();
    l.set_draining(true);
    assert!(l.holds_work(None));
    l.set_work_survives(true);
    assert!(!l.holds_work(None));
    l.set_draining(false);
    l.set_draining(true);
    assert!(l.holds_work(None), "a new drain starts with the door shut");
}
