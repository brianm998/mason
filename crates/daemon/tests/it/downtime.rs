// SPDX-License-Identifier: GPL-3.0-or-later

//! The downtime alert after a reboot (#1611): its length, the boot time, and the tasks that lost
//! a step host inside the window, and no others. Every time is injected.

use crate::support::*;
use mason_daemon::downtime::{self, Entry};
use mason_store::HostLossRow;

fn loss(task: u64, at: u64) -> HostLossRow {
    HostLossRow {
        host_id: format!("h{task}"),
        task,
        run: 1,
        step: "develop".into(),
        lost_at_ms: at,
        detail: "gone".into(),
        retried: true,
    }
}

#[test]
fn the_alert_names_the_length_and_only_the_tasks_inside_the_window() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let d = s.start();
    let now = mason_daemon::daemon::now_ms();
    let from = now - 4 * 3_600_000;
    let boot = from + 3_600_000;
    d.store.record_host_loss(loss(1568, from + 1000)).unwrap();
    d.store
        .record_host_loss(loss(77, from - 3_600_000))
        .unwrap();
    let e = Entry {
        from_ms: from,
        to_ms: now,
        boot_ms: boot,
    };
    std::fs::write(
        d.cfg.data_dir.join("downtime.log"),
        format!("{} {} {}\n", e.from_ms, e.to_ms, e.boot_ms),
    )
    .unwrap();
    let a = downtime::alerts(&d);
    assert_eq!(a.len(), 1, "{a:?}");
    let t = &a[0].2;
    assert!(t.contains("down for 4h:"), "{t}");
    assert!(t.contains("#1568") && !t.contains("#77"), "{t}");
}

#[test]
fn a_loss_seen_after_the_start_with_its_last_beat_before_the_boot_is_listed() {
    let s = Scratch::new("true", serde_json::json!({"steps": {}}));
    let d = s.start();
    let now = mason_daemon::daemon::now_ms();
    let from = now - 600_000;
    let boot = from + 120_000;
    let e = Entry {
        from_ms: from,
        to_ms: now - 60_000,
        boot_ms: boot,
    };
    std::fs::write(
        d.cfg.data_dir.join("downtime.log"),
        format!("{} {} {}\n", e.from_ms, e.to_ms, e.boot_ms),
    )
    .unwrap();
    let mark = mason_step_host::registry::RESTART_MARK;
    let clock = mason_step_host::registry::clock(boot);
    let mut named = loss(1642, now);
    named.detail = format!("gone; {mark}{clock} (boot time), last heartbeat 120 s before it");
    d.store.record_host_loss(named).unwrap();
    // Seen after the start but with no restart named: not this downtime's.
    d.store.record_host_loss(loss(5, now)).unwrap();
    let a = downtime::alerts(&d);
    assert_eq!(a.len(), 1, "{a:?}");
    assert!(
        a[0].2.contains("#1642") && !a[0].2.contains("#5"),
        "{}",
        a[0].2
    );
}
