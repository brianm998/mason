// SPDX-License-Identifier: GPL-3.0-or-later

//! #1960: a runner request that does not fit sets its units aside only for
//! `[order] pool_reserve_max_s`. The fake GitHub pool is nearly full, a check wants 8 units, and a
//! 1-unit test step behind it is granted once the reservation has lapsed; the check is granted
//! when the units are free. No duration is asserted: the test waits for the events.

use crate::support::wait_for;
use mason_daemon::cpu::FakeCpu;
use mason_daemon::sched::{Broker, LeaseState};
use std::collections::BTreeMap;

fn gha(n: u32) -> BTreeMap<String, u32> {
    [("gha".to_string(), n)].into()
}

fn granted(b: &Broker, id: u64) -> bool {
    matches!(b.lease_poll(id), LeaseState::Granted { .. })
}

#[test]
fn a_small_step_passes_a_stuck_big_request_after_the_reservation_lapses() {
    let dir = std::env::temp_dir().join(format!("mason-pool-reserve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = mason_daemon::sched::parse_resource_cfg(
        "[pools]\ngha = 18\n[order]\npool_reserve_max_s = 1\n",
    )
    .unwrap();
    assert_eq!(cfg.pool_reserve_max_s, 1);
    let b = Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        10,
        FakeCpu::new(0),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap();

    let others = b.lease_open("others", &gha(14));
    assert!(granted(&b, others));
    // The check a node gave back wants 8 and does not fit; a test step wants 1 behind it.
    let check = b.lease_open("check #1624", &gha(8));
    let step = b.lease_open("test step", &gha(1));
    assert!(!granted(&b, check));
    // Once the check's reservation has lapsed the step is granted; the check still waits.
    wait_for("the step to pass the lapsed reservation", 60, || {
        granted(&b, step)
    });
    assert!(!granted(&b, check));
    // The units come free: the check keeps its place and is granted.
    b.lease_close(others);
    b.lease_close(step);
    wait_for("the check to be granted when 8 are free", 60, || {
        granted(&b, check)
    });
    b.lease_close(check);
}

/// #2109: a pool kept full by 1-unit requests still grants a 4-unit request, because it
/// reserves again after the lapse. Waits for events, not durations.
#[test]
fn a_four_unit_request_is_granted_in_a_pool_of_single_unit_requests() {
    let dir = std::env::temp_dir().join(format!("mason-pool-again-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = mason_daemon::sched::parse_resource_cfg(
        "[pools]\ngha = 8\n[order]\npool_reserve_max_s = 1\n",
    )
    .unwrap();
    let b = Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        10,
        FakeCpu::new(0),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap();
    let mut singles: Vec<u64> = (0..8)
        .map(|i| b.lease_open(&format!("check {i}"), &gha(1)))
        .collect();
    for id in &singles {
        assert!(granted(&b, *id));
    }
    let big = b.lease_open("test step", &gha(4));
    // Each time a single finishes, another asks; the big one must still get its turn.
    let mut next = 8;
    let mut done = false;
    for _ in 0..400 {
        if granted(&b, big) {
            done = true;
            break;
        }
        let id = singles.remove(0);
        if granted(&b, id) {
            b.lease_close(id);
        } else {
            singles.push(id);
        }
        singles.push(b.lease_open(&format!("check {next}"), &gha(1)));
        next += 1;
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(done, "the 4-unit request was starved");
}
