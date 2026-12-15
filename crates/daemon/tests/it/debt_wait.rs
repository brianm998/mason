// SPDX-License-Identifier: GPL-3.0-or-later

//! A payment that waits for its slots polls its one debt, not every debt: the wait goes on
//! while the debt is open and ends once it is closed.

use crate::support;
use support::*;

#[test]
fn a_waiting_payment_stops_waiting_once_its_debt_is_closed() {
    let s = Scratch::new("true", happy_script());
    let d = s.start();
    let open = d
        .store
        .add_debt(1, "scratch", "suite:checks", "owed", "brian", false, 1)
        .unwrap();
    let other = d
        .store
        .add_debt(2, "scratch", "suite:checks", "owed", "brian", false, 2)
        .unwrap();
    assert!(mason_daemon::suites::debt_wait_goes_on(&d, open));
    d.store.pay_debt(open, 10, "green").unwrap();
    assert!(!mason_daemon::suites::debt_wait_goes_on(&d, open));
    assert!(
        mason_daemon::suites::debt_wait_goes_on(&d, other),
        "another debt's closing does not end this wait"
    );
    assert!(
        !mason_daemon::suites::debt_wait_goes_on(&d, other + 100),
        "a debt that does not exist is not waited for"
    );
}
