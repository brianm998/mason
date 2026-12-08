// SPDX-License-Identifier: GPL-3.0-or-later

//! Narrowing is driven by the changed files and the measured coverage alone. The last full test's
//! verdict and age decide nothing: a red one, an old one, a red one with no jobs on record or
//! none at all leave a batch narrowed. The nightly's job is to find reds and file tickets.
//!
//! Real git, real suites, the real coordinator, as in `ci_schedule.rs`; no timing is asserted.

use super::ci_schedule::narrowing_world;
use crate::support::*;
use mason_daemon::Daemon;
use std::sync::Arc;

/// A finished red full test of an older commit, `age_ms` old, with `red` as its red jobs
/// ("" for none on record).
fn red_full_test(d: &Arc<Daemon>, red: &str, age_ms: u64) {
    let id = d
        .store
        .add_full_test(&mason_store::FullTestRow {
            project: "scratch".into(),
            schedule: "nightly".into(),
            commit: "oldsha".into(),
            trigger: "nightly".into(),
            started_ms: 1,
            ..Default::default()
        })
        .unwrap();
    if !red.is_empty() {
        d.store.set_full_test_red(id, red).unwrap();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    d.store
        .finish_full_test(id, now - age_ms, "red", "")
        .unwrap();
}

/// Land one task that changes `crates/a` and return what the suite was asked to run.
fn what_ran(w: &crate::support::lw::W, log: &std::path::Path) -> String {
    let t = w.task("one", &[("crates/a/src/lib.rs", "// changed\n")]);
    wait_for("the task to land", 120, || w.landed(t));
    std::fs::read_to_string(log).unwrap()
}

fn assert_narrowed(ran: &str) {
    assert!(!ran.contains("whole"), "{ran}");
    assert!(ran.lines().any(|l| l.contains("-p a")), "{ran}");
    assert!(!ran.lines().any(|l| l.contains("-p b")), "{ran}");
}

#[test]
fn an_old_red_full_test_with_an_unticketed_job_does_not_reduce_narrowing() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = narrowing_world(&log);
    red_full_test(
        &w.d,
        r#"[{"workflow":"CI","job":"windows","group":"windows","signatures":[]}]"#,
        100 * 3_600_000,
    );
    assert_narrowed(&what_ran(&w, &log));
    let notes: Vec<String> =
        w.d.store
            .batches(Some("scratch"), 10)
            .unwrap()
            .into_iter()
            .map(|b| b.note)
            .collect();
    assert!(
        notes
            .iter()
            .all(|n| !n.contains("narrowed past") && !n.contains("no open ticket")),
        "{notes:?}"
    );
}

#[test]
fn a_red_full_test_with_no_jobs_on_record_does_not_reduce_narrowing() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = narrowing_world(&log);
    red_full_test(&w.d, "", 0);
    assert_narrowed(&what_ran(&w, &log));
}

#[test]
fn a_project_with_no_full_test_on_record_still_narrows() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ran");
    let w = narrowing_world(&log);
    assert!(w
        .d
        .store
        .full_tests("scratch", "nightly")
        .unwrap()
        .is_empty());
    assert_narrowed(&what_ran(&w, &log));
}
