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
    // The worst stall (900 ms) came after the first record had taken the mark.
    let (load, marks) = health::parse_late_context(&rows.last().unwrap().detail);
    assert_eq!(load.is_some(), cfg!(unix));
    assert!(marks.is_empty(), "{marks:?}");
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

#[test]
fn a_late_row_carries_the_load_and_the_marks_of_its_stall() {
    let (_s, d, _t, _g) = crate::health::world(json!([]));
    d.mark_work("disk-probe");
    d.mark_work("disk-probe");
    d.mark_work("GET /api/tasks");
    d.record_stall(Duration::from_millis(900));
    health::note_late_loop(&d, 1_000);
    let rows = d.store.health_since(&["late"], 0).unwrap();
    let (_, marks) = health::parse_late_context(&rows.last().unwrap().detail);
    assert_eq!(marks, ["disk-probe", "GET_/api/tasks"]);
    // No loop was raised in this process, so the row says so.
    let detail = &rows.last().unwrap().detail;
    assert!(detail.ends_with(" class=default"), "{detail}");
    let row = health::late_detail(1, 5, "x", Some(100), &["a", "b c"], "user-interactive");
    assert!(row.ends_with(" class=user-interactive"), "{row}");
    assert_eq!(health::parse_late_detail(&row), (1, 5, "x".to_string()));
    assert_eq!(
        health::parse_late_context(&row),
        (Some(100), vec!["a".to_string(), "b_c".to_string()])
    );
    assert_eq!(health::parse_late_context("2"), (None, vec![]));
    // A row written before the class was recorded still reads.
    let old = "3 worst_ms=900 work=x load=100 marks=a,b";
    assert_eq!(health::parse_late_detail(old), (3, 900, "x".to_string()));
    assert_eq!(
        health::parse_late_context(old),
        (Some(100), vec!["a".to_string(), "b".to_string()])
    );
}
