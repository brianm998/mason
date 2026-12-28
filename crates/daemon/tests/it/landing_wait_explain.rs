// SPDX-License-Identifier: GPL-3.0-or-later

//! #2770: a landing batch's run that waits for runner units says what the scheduler says: the
//! units it wants and how many are free, who holds the rest, and whether its reservation has
//! lapsed. The words come from [`Broker::batch_waits`]; nothing here asserts a duration, the
//! lapse is waited for as a condition.

use crate::support::wait_for;
use mason_daemon::cpu::FakeCpu;
use mason_daemon::sched::{Broker, LeaseState};
use std::collections::BTreeMap;

fn gha(n: u32) -> BTreeMap<String, u32> {
    [("gha".to_string(), n)].into()
}

fn broker(name: &str, cfg: &str) -> std::sync::Arc<Broker> {
    let dir = std::env::temp_dir().join(format!("mason-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = mason_daemon::sched::parse_resource_cfg(cfg).unwrap();
    Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        10,
        FakeCpu::new(0),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap()
}

#[test]
fn a_batch_run_waiting_for_units_reports_units_free_and_holders() {
    let b = broker("lwe-units", "[pools]\ngha = 8\n");
    let others = b.lease_open("check #1624", &gha(6));
    assert!(matches!(b.lease_poll(others), LeaseState::Granted { .. }));
    let run = b.lease_open("b1535-r1-bis2-4", &gha(8));
    assert!(!matches!(b.lease_poll(run), LeaseState::Granted { .. }));
    wait_for("the wait to be published", 60, || {
        let _ = b.lease_poll(run);
        !b.batch_waits(1535).is_empty()
    });
    let waits = b.batch_waits(1535);
    let (label, text) = &waits[0];
    assert_eq!(label, "b1535-r1-bis2-4");
    assert!(text.starts_with("8 gha, 2 free"), "{text}");
    assert!(text.contains("6 of 8 in use"), "{text}");
    assert!(text.contains("check #1624"), "{text}");
    assert!(
        b.batch_waits(15).is_empty(),
        "another batch's id is not a prefix match"
    );
    b.lease_close(run);
    b.lease_close(others);
}

#[test]
fn the_waiting_line_says_the_reservation_lapsed() {
    let b = broker(
        "lwe-lapse",
        "[pools]\ngha = 8\n[order]\npool_reserve_max_s = 1\n",
    );
    let others = b.lease_open("check #1624", &gha(6));
    assert!(matches!(b.lease_poll(others), LeaseState::Granted { .. }));
    let run = b.lease_open("b1535-r1-bis2-4", &gha(8));
    wait_for("the lapse to be reported", 60, || {
        let _ = b.lease_poll(run);
        b.batch_waits(1535)
            .iter()
            .any(|(_, t)| t.contains("reserving lapsed"))
    });
    b.lease_close(run);
    b.lease_close(others);
}
