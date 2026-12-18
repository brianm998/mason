// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Landing time estimates by batch kind (#3174): recorded landed batches are data and the clock
//! is passed in. Nothing here asserts a duration it measured.

use super::ci_schedule::narrowing_world;
use mason_core::landing_eta::BatchKind;
use mason_daemon::landing_eta;
use mason_daemon::Daemon;

const MIN: u64 = 60_000;

/// A landed batch of `tasks` with the given steps `(step, round, from_min, to_min, outcome)`;
/// it was formed at minute 0 and landed at the last step's end.
fn landed(d: &Daemon, tasks: &str, steps: &[(&str, u64, u64, u64, &str)]) {
    let t = |m: u64| 1_000_000 + m * MIN;
    let id = d.store.add_batch("scratch", tasks, t(0)).unwrap();
    for (step, round, from, to, outcome) in steps {
        d.store.add_batch_step(id, step, *round, t(*from)).unwrap();
        d.store.end_batch_step(id, outcome, t(*to)).unwrap();
    }
    let last = steps.iter().map(|s| s.3).max().unwrap_or(0);
    d.store
        .set_batch(id, "landed", tasks, "", "", "", true, t(last))
        .unwrap();
}

/// A tested batch that took `len` minutes.
fn tested(d: &Daemon, tasks: &str, len: u64) {
    landed(
        d,
        tasks,
        &[
            ("forming", 1, 0, 1, "done"),
            ("suites", 1, 1, len - 3, "done"),
            ("promoting", 1, len - 3, len, "done"),
        ],
    );
}

/// An express batch (its suites step skipped) that took `len` minutes.
fn express(d: &Daemon, tasks: &str, len: u64) {
    landed(
        d,
        tasks,
        &[
            ("forming", 1, 0, 1, "done"),
            ("suites", 1, 1, 1, "skipped"),
            ("promoting", 1, 1, len, "done"),
        ],
    );
}

fn texts(d: &Daemon, kinds: &[BatchKind]) -> Vec<String> {
    landing_eta::queue_texts(d, "scratch", kinds, &[], 1_000_000)
}

#[test]
fn an_express_group_uses_the_express_median() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let d = w.d.clone();
    for i in 0..3 {
        tested(&d, &format!("{}", 10 + i), 10);
        express(&d, &format!("{}", 20 + i), 25);
    }
    let fs = landing_eta::forecasts(&d, "scratch", &[BatchKind::Express, BatchKind::Solo]);
    assert_eq!(fs[0].unwrap().len_ms, 25 * MIN);
    assert_eq!(fs[1].unwrap().len_ms, 10 * MIN);
    // Two express groups in a row each take the express length, not the tested one.
    let at = |t: &str| t.to_string();
    let both = texts(&d, &[BatchKind::Express, BatchKind::Express]);
    let mixed = texts(&d, &[BatchKind::Solo, BatchKind::Express]);
    assert_ne!(at(&both[1]), at(&mixed[1]), "{both:?} {mixed:?}");
}

#[test]
fn a_fold_recheck_is_counted_in_the_batch_length() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let d = w.d.clone();
    // Landed after a second promote run (a fold re-check): the length is the whole of it.
    landed(
        &d,
        "1",
        &[
            ("forming", 1, 0, 1, "done"),
            ("suites", 1, 1, 8, "done"),
            ("promoting", 1, 8, 10, "done"),
            ("promoting", 2, 10, 30, "done"),
        ],
    );
    let f = landing_eta::forecasts(&d, "scratch", &[BatchKind::Solo])[0].unwrap();
    assert_eq!(f.len_ms, 30 * MIN);
    // A kind with no re-check in its history gets the expected one when develop is moving.
    express(&d, "2", 12);
    let e = landing_eta::forecasts(&d, "scratch", &[BatchKind::Express])[0].unwrap();
    assert_eq!(e.len_ms, 12 * MIN);
    assert_eq!(e.recheck_added_ms, 20 * MIN);
}

#[test]
fn the_estimate_names_its_source() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let d = w.d.clone();
    assert_eq!(texts(&d, &[BatchKind::Solo]), vec![String::new()]);
    tested(&d, "1", 10);
    tested(&d, "2", 12);
    let t = texts(&d, &[BatchKind::Solo, BatchKind::Express]);
    assert!(t[0].contains("solo median of 2 batches"), "{t:?}");
    assert!(t[1].contains("median of 2 batches of every kind"), "{t:?}");
}
