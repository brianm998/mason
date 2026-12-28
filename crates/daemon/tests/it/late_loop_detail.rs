// SPDX-License-Identifier: GPL-3.0-or-later

//! The `late` health row carries the worst stall's ms and the last marked work (s3320).

use mason_daemon::health;
use serde_json::json;
use std::time::Duration;

#[test]
fn a_late_row_carries_the_worst_stall() {
    let (_s, d, _t, _g) = crate::health::world(json!([]));
    d.mark_work("disk-probe");
    for ms in [300, 900, 400] {
        d.record_stall(Duration::from_millis(ms));
    }
    health::note_late_loop(&d, 1_000);
    let rows = d.store.health_since(&["late"], 0).unwrap();
    let (count, worst, work) = health::parse_late_detail(&rows.last().unwrap().detail);
    assert_eq!((count, worst, work.as_str()), (3, 900, "disk-probe"));
    health::note_late_loop(&d, 2_000);
    assert_eq!(
        d.store.health_since(&["late"], 0).unwrap().len(),
        rows.len()
    );
}

#[test]
fn a_bare_count_row_reads_as_worst_zero() {
    assert_eq!(health::parse_late_detail("2"), (2, 0, "none".to_string()));
}
