// SPDX-License-Identifier: GPL-3.0-or-later

//! The dynamic landing/release reserve of the `gha` pool: a step expected to end soon reserves
//! the units its landing needs, the reserve is capped, and an unused one is given back when its
//! window has passed. The clock is an argument of the forecast, so nothing here waits.

use crate::support::*;
use mason_daemon::sched::{Forecast, ReservePolicy};

const MIN: u64 = 60_000;

fn policy(cap: u32) -> ReservePolicy {
    ReservePolicy {
        cap,
        landing_ms: 10 * MIN,
        release_ms: 20 * MIN,
    }
}

fn world(cap: u32) -> (Scratch, std::sync::Arc<mason_daemon::daemon::Daemon>) {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    d.broker.set_landing_units(0);
    let own = d.broker.used("gha");
    d.broker.set_limit("gha", 10 + own).unwrap();
    d.broker.set_reserve_policy(policy(cap));
    (s, d)
}

fn landing(ends_at_ms: u64, units: u32) -> Forecast {
    Forecast {
        ends_at_ms,
        units,
        release: false,
    }
}

#[test]
fn a_test_step_near_its_end_reserves_landing_units() {
    let (_s, d) = world(6);
    let now = 1_000 * MIN;
    d.broker.set_forecast(
        now,
        vec![
            landing(now + 5 * MIN, 2),
            // Too far off for the landing window.
            landing(now + 60 * MIN, 3),
            // A release has its own, longer window.
            Forecast {
                ends_at_ms: now + 15 * MIN,
                units: 1,
                release: true,
            },
        ],
    );
    assert_eq!(d.broker.reserved_units(), 3);
}

#[test]
fn the_reserve_never_exceeds_its_cap() {
    let (_s, d) = world(4);
    let now = 1_000 * MIN;
    d.broker
        .set_forecast(now, (0..10).map(|i| landing(now + i * MIN, 3)).collect());
    assert_eq!(d.broker.reserved_units(), 4);
}

#[test]
fn an_unused_reserve_is_released_after_its_window() {
    let (_s, d) = world(6);
    let now = 1_000 * MIN;
    let items = vec![landing(now + 5 * MIN, 2)];
    d.broker.set_forecast(now, items.clone());
    assert_eq!(d.broker.reserved_units(), 2);
    // Still inside the window after the expected end.
    d.broker.set_forecast(now + 10 * MIN, items.clone());
    assert_eq!(d.broker.reserved_units(), 2);
    // The window after the end has passed and nothing landed: the units are given back.
    d.broker.set_forecast(now + 16 * MIN, items);
    assert_eq!(d.broker.reserved_units(), 0);
}
