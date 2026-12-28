// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]

//! Estimated finish times for landing batches (#3010) against a real daemon's store: recorded
//! suite runs and recorded step entries are data; the clock is passed in. Nothing here asserts
//! a duration it measured.

use super::ci_schedule::narrowing_world;
use crate::support::*;
use mason_core::landing_step::Entry;
use mason_daemon::landing_eta;
use mason_daemon::placetimes as pt;
use mason_daemon::Daemon;
use mason_protocol::BatchSuiteProgress;
use serde_json::Value;
use std::sync::Arc;

const MIN: u64 = 60_000;

fn serve(d: &Arc<Daemon>) -> u16 {
    let d2 = d.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(mason_daemon::http::serve(d2));
    });
    let info = d.cfg.info_path();
    let mut port = 0;
    wait_for("the socket to be served", 20, || {
        std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["port"].as_u64())
            .map(|p| port = p as u16)
            .is_some()
    });
    remember_secret(port, d);
    port
}

fn suite_names(d: &Daemon) -> Vec<String> {
    let pid = d.project_id_by_name("scratch").expect("scratch");
    let names: Vec<String> = d
        .current_def(pid)
        .testing
        .suites
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert!(!names.is_empty(), "the scratch project has a suite");
    names
}

/// The recorded whole runs of every suite on GitHub: 10 to 31 min, p50 19, p90 24.
fn record_runs(d: &Daemon, suites: &[String]) {
    for s in suites {
        for m in [15, 20, 10, 16, 22, 15, 31, 13, 24, 19] {
            pt::record(d, "scratch", s, pt::GITHUB, pt::GITHUB, m * MIN, MIN, false);
        }
    }
}

/// A finished batch with the given steps `(step, round, from_min, to_min, outcome)`.
fn old_batch(d: &Daemon, steps: &[(&str, u64, u64, u64, &str)]) -> u64 {
    let t = |m: u64| 1_000_000 + m * MIN;
    let id = d.store.add_batch("scratch", "1", t(0)).unwrap();
    for (step, round, from, to, outcome) in steps {
        d.store.add_batch_step(id, step, *round, t(*from)).unwrap();
        d.store.end_batch_step(id, outcome, t(*to)).unwrap();
    }
    let last = steps.iter().map(|s| s.3).max().unwrap_or(0);
    d.store
        .set_batch(id, "landed", "1", "", "", "", true, t(last))
        .unwrap();
    id
}

fn history(d: &Daemon) {
    // Green: lint 2 min, build floor 5, promoting 3.
    old_batch(
        d,
        &[
            ("forming", 1, 0, 1, "done"),
            ("lint", 1, 1, 3, "done"),
            ("build", 1, 3, 8, "done"),
            ("suites", 1, 8, 28, "done"),
            ("promoting", 1, 28, 31, "done"),
        ],
    );
    // Red once: 74 min in all, the round that landed took 20 of them.
    old_batch(
        d,
        &[
            ("forming", 1, 0, 1, "done"),
            ("suites", 1, 1, 31, "failed"),
            ("finding_cause", 1, 31, 51, "done"),
            ("suites", 2, 51, 71, "done"),
            ("promoting", 2, 71, 74, "done"),
        ],
    );
}

/// A live batch in its suites step since `entered`, with lint and the build floor behind it.
fn live_batch(d: &Daemon, entered: u64) -> mason_store::BatchRow {
    let id = d
        .store
        .add_batch("scratch", "2", entered - 20 * MIN)
        .unwrap();
    for step in ["forming", "lint", "build"] {
        d.store
            .add_batch_step(id, step, 1, entered - 20 * MIN)
            .unwrap();
        d.store
            .end_batch_step(id, "done", entered - 10 * MIN)
            .unwrap();
    }
    d.store.add_batch_step(id, "suites", 1, entered).unwrap();
    d.store
        .set_batch(id, "verifying", "", "", "", "", false, entered)
        .unwrap();
    d.store
        .batches(Some("scratch"), 50)
        .unwrap()
        .into_iter()
        .find(|b| b.id == id)
        .unwrap()
}

fn entries_of(d: &Daemon, batch: u64) -> Vec<Entry> {
    d.store
        .batch_steps(batch)
        .unwrap()
        .iter()
        .filter_map(|r| {
            Some(Entry {
                step: mason_core::landing_step::StepId::from_id(&r.step)?,
                round: r.round,
                entered_ms: r.entered_at,
                left_ms: r.left_at,
                outcome: r.outcome.clone(),
            })
        })
        .collect()
}

#[test]
fn the_landing_view_gives_a_green_finish_and_a_red_round_cost() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let d = w.d.clone();
    let suites = suite_names(&d);
    record_runs(&d, &suites);
    history(&d);
    let now = mason_daemon::daemon::now_ms();
    let b = live_batch(&d, now - 5 * MIN);
    let entries = entries_of(&d, b.id);
    let running: Vec<BatchSuiteProgress> = suites
        .iter()
        .map(|n| BatchSuiteProgress {
            name: n.clone(),
            place: "GitHub".into(),
            activity: "step 2 of 5".into(),
            ..Default::default()
        })
        .collect();
    // 5 min into a 19 min p50 run leaves 14; the promoting tail is 3 min: 17 min if green.
    let est = landing_eta::for_batch(&d, &b, &entries, &running, now).expect("estimate");
    assert_eq!(est.green_ms, Some(17 * MIN));
    assert_eq!(est.red_round_ms, Some(54 * MIN));
    assert!(est.text.starts_with("lands ~"), "{}", est.text);
    assert!(
        est.text.ends_with("if green, +~54 min per red round"),
        "{}",
        est.text
    );
    // Red: counted from the next round, a whole run (wait 1 + 19 min), the tail steps still
    // ahead (lint 2, build 5, promoting 3) and a red round (54).
    let red = mason_store::BatchRow {
        phase: "red".into(),
        ..b.clone()
    };
    let est = landing_eta::for_batch(&d, &red, &entries, &running, now).expect("estimate");
    assert_eq!(est.green_ms, Some((20 + 10 + 54) * MIN));
    assert!(
        est.text.contains("if the next round is green"),
        "{}",
        est.text
    );
    // A finished batch has none.
    let done = mason_store::BatchRow {
        finished_at: Some(now),
        ..b.clone()
    };
    assert_eq!(
        landing_eta::for_batch(&d, &done, &entries, &running, now),
        None
    );

    // The same fields on /landing, the line `mason landing` prints from.
    let port = serve(&d);
    let v: Value = serde_json::from_str(&http_get(port, "/landing")).unwrap();
    let live = v["batches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == b.id)
        .expect("the live batch");
    assert!(live["eta_green_ms"].as_u64().unwrap() > 0, "{live}");
    assert_eq!(live["eta_red_round_ms"].as_u64(), Some(54 * MIN), "{live}");
    let line = live["eta_text"].as_str().unwrap();
    assert!(
        line.starts_with("lands ~") && line.contains("per red round"),
        "{line}"
    );
}

#[test]
fn an_ended_batch_records_its_estimate_and_actual() {
    let dir = tempfile::tempdir().unwrap();
    let w = narrowing_world(&dir.path().join("ran"));
    let d = w.d.clone();
    let suites = suite_names(&d);
    record_runs(&d, &suites);
    history(&d);
    let now = mason_daemon::daemon::now_ms();
    let b = live_batch(&d, now - 5 * MIN);
    let entries = entries_of(&d, b.id);
    // Seeing the batch keeps its first green estimate ...
    let est = landing_eta::for_batch(&d, &b, &entries, &[], now).expect("estimate");
    let first = now + est.green_ms.expect("green");
    // ... and a later look does not replace it.
    landing_eta::for_batch(&d, &b, &entries, &[], now + 10 * MIN).expect("estimate");
    assert!(d.store.batch_eta_errors("scratch", 10).unwrap().is_empty());
    // It lands 30 min after the estimate.
    let actual = first + 30 * MIN;
    d.store
        .set_batch(b.id, "landed", "2", "", "", "", true, actual)
        .unwrap();
    let rows = d.store.batch_eta_errors("scratch", 10).unwrap();
    assert_eq!(rows, vec![(b.id, first, actual, true)]);
    assert_eq!(
        landing_eta::accuracy_text(&d, "scratch").as_deref(),
        Some("estimates: batches landed a median of 30 min late (last 1)")
    );
}
