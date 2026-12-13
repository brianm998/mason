// SPDX-License-Identifier: GPL-3.0-or-later

//! A full store (#2404), simulated by capping the database's page count: the daemon stays up,
//! the disk alert stands while appends are refused at once, the task views do not change, no
//! replay of the log runs, and after the cap is lifted the next probe clears the alert.

use crate::support::*;
use mason_core::*;
use mason_daemon::attention;
use mason_store::StoreError;
use serde_json::json;

#[test]
fn a_full_store_keeps_the_daemon_up_and_recovers_when_room_returns() {
    let s = Scratch::new(
        "true",
        json!({"steps": {"explore": [explore_turn()], "develop": []}}),
    );
    let d = s.start_with(|c| c.owner_names = vec!["brian".into()]);
    // Nothing runs while the store is full: the queue is held on purpose.
    attention::pause(&d, "", "claims", "brian", 600).unwrap();
    let t = file_task(&d, "Held while the disk is full");
    let replays = d.store.replay_count();
    let before = d.world().unwrap();
    let tasks_before = format!("{:?}", before.tasks);

    d.store.cap_pages(Some(0)).unwrap();
    d.store.set_full_probe_interval_ms(u64::MAX / 2);
    let mut refused = None;
    for _ in 0..500_000 {
        if let Err(e) = d.emit(EventKind::Tick) {
            refused = Some(e);
            break;
        }
    }
    assert!(matches!(refused, Some(StoreError::Full)), "{refused:?}");
    assert!(d.store_full_since().is_some());
    for _ in 0..5 {
        assert!(matches!(d.emit(EventKind::Tick), Err(StoreError::Full)));
    }
    attention::sync_alerts(&d);
    assert!(
        attention::alerts_now(&d).iter().any(|a| a.0 == "disk"),
        "the disk alert stands"
    );
    assert_eq!(
        format!("{:?}", d.world().unwrap().tasks),
        tasks_before,
        "the task views are unchanged"
    );
    assert_eq!(
        d.store.replay_count(),
        replays,
        "a refused append replayed the log"
    );

    // Room returns and a probe is due: the next append succeeds and the alert clears.
    d.store.cap_pages(None).unwrap();
    d.store.set_full_probe_interval_ms(0);
    wait_for("an append succeeds after the cap is lifted", 30, || {
        d.emit(EventKind::Tick).is_ok()
    });
    assert!(d.store_full_since().is_none());
    wait_for("the disk alert clears", 30, || {
        attention::alerts_now(&d).iter().all(|a| a.0 != "disk")
    });
    assert_eq!(d.store.replay_count(), replays);
    assert!(d.world().unwrap().tasks.contains_key(&t));
}
