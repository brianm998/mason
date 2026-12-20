// SPDX-License-Identifier: GPL-3.0-or-later

//! A stall names only work marked on the loop thread, not a mark from another thread (s3359).

use mason_daemon::health;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn a_mark_on_another_thread_is_not_named() {
    let (_s, d, _t, _g) = crate::health::world(json!([]));
    let d2 = Arc::clone(&d);
    std::thread::spawn(move || d2.mark_work("disk-probe"))
        .join()
        .unwrap();
    d.record_stall(Duration::from_millis(715));
    health::note_late_loop(&d, 1_000);
    let rows = d.store.health_since(&["late"], 0).unwrap();
    let detail = &rows.last().unwrap().detail;
    assert!(!detail.contains("disk-probe"), "{detail}");
    let (_, worst, work) = health::parse_late_detail(detail);
    assert_eq!((worst, work.as_str()), (715, "unknown"));
}

#[test]
fn a_mark_on_the_same_thread_is_named() {
    let (_s, d, _t, _g) = crate::health::world(json!([]));
    d.mark_work("disk-probe");
    d.record_stall(Duration::from_millis(715));
    health::note_late_loop(&d, 1_000);
    let rows = d.store.health_since(&["late"], 0).unwrap();
    let (_, _, work) = health::parse_late_detail(&rows.last().unwrap().detail);
    assert_eq!(work, "disk-probe");
}
