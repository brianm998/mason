// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 3826: the polls of a node are folded into 5-minute buckets, kept in the timing history
//! and read back by hour. Statuses are fed with fixed times; no timing is asserted.

use mason_core::introspect::{slowdowns, Thresholds, TimingSample, NODE_SERIES_PREFIX};
use mason_daemon::node_load::{coordinator_cpu_pct, report, Here, LoadHistory, BUCKET_MS};
use mason_daemon::nodes::View;
use mason_protocol::{CpuShare, CpuUsage};
use mason_store::Store;
use serde_json::{json, Value};

const NID: &str = "n1";
const HOUR: u64 = 3_600_000;
/// The start of an hour, and so of a bucket.
const T0: u64 = 500_000 * HOUR;

fn status(cpu: u64, jobs: u64) -> Value {
    json!({
        "accepting": true, "cpu_pct": cpu, "other_cpu_pct": cpu / 2,
        "jobs": {"running": jobs, "max": 2},
        "memory": {"pressure": 1, "swap_used_mb": cpu * 10},
        "disk_free_gb": 200 - cpu,
    })
}

fn answered(status: Value) -> View {
    View {
        status: Some(status),
        ..View::default()
    }
}

/// Feed the polls `(seconds after T0, view)`, then one in the next bucket to end the first,
/// save what comes out and report the hour.
fn run(polls: Vec<(u64, View)>, here: Here<'_>) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("mason.db")).unwrap();
    let mut h = LoadHistory::default();
    for (s, v) in &polls {
        let rows = h.add(NID, T0 + s * 1000, v, here);
        assert!(rows.is_empty(), "a bucket is saved only when it is full");
    }
    let rows = h.add(NID, T0 + BUCKET_MS, &answered(status(0, 0)), here);
    store.add_timing_samples(&rows).unwrap();
    let kept = store.timing_samples_between(T0, T0 + HOUR).unwrap();
    assert!(kept.iter().all(|s| s.key == NID && s.project.is_empty()));
    report(&kept, NID, T0 + BUCKET_MS, 1)
}

#[test]
fn polls_are_folded_into_buckets_with_mean_and_peak() {
    let r = run(
        vec![
            (0, answered(status(10, 0))),
            (5, answered(status(30, 2))),
            (10, answered(status(50, 1))),
        ],
        Here::default(),
    );
    let h = &r["hours"][0];
    assert_eq!(h["cpu_mean"], 30.0);
    assert_eq!(h["cpu_peak"], 50);
    assert_eq!(h["other_cpu_mean"], 15.0);
    assert_eq!(h["other_cpu_peak"], 25);
    assert_eq!(h["jobs_mean"], 1.0);
    assert_eq!(h["jobs_peak"], 2);
    assert_eq!(h["mem_pressure_peak"], 1);
    assert_eq!(h["swap_mb_peak"], 500);
    assert_eq!(h["disk_gb_low"], 150);
    // Two jobs of two for the 5 s the second poll stands for, of 10 s watched.
    assert_eq!(h["observed_s"], 10);
    assert_eq!(h["full_s"], 5);
    assert_eq!(r["summary"]["full_share"], 0.5);
    assert_eq!(r["summary"]["swap_mb_peak"], 500);
}

#[test]
fn a_failed_poll_is_unreachable_time_not_zero_load() {
    // The view of a failed poll still holds the last status read.
    let failed = View {
        failures: 1,
        ..answered(status(40, 1))
    };
    let silent = json!({"accepting": true, "cpu_pct": 60});
    let r = run(
        vec![
            (0, answered(status(40, 1))),
            (5, failed.clone()),
            (10, failed),
            (15, answered(silent)),
        ],
        Here::default(),
    );
    let h = &r["hours"][0];
    assert_eq!(h["unreachable_s"], 10);
    assert_eq!(h["observed_s"], 15);
    assert_eq!(h["cpu_mean"], 50.0);
    // What the last answer did not say is left out of it, not counted as 0.
    assert_eq!(h["other_cpu_mean"], 20.0);
    assert_eq!(h["jobs_mean"], 1.0);
    assert_eq!(h["disk_gb_low"], 160);
}

#[test]
fn refused_time_is_kept_by_reason() {
    let no = |why: &str| answered(json!({"accepting": false, "why_not": why}));
    let r = run(
        vec![
            (0, answered(status(10, 0))),
            (5, no("CPU 80 % from other work (limit 50 %)")),
            (15, no("CPU 90 % from other work (limit 50 %)")),
            (20, no("all 2 job slots are in use")),
        ],
        Here::default(),
    );
    let h = &r["hours"][0];
    assert_eq!(
        h["refused_s"],
        json!({"other CPU": 15, "job slots full": 5})
    );
    assert_eq!(r["summary"]["refused_share"], 1.0);
    assert_eq!(r["summary"]["top_reason"], "other CPU");
}

#[test]
fn a_node_on_the_coordinators_mac_shows_the_coordinators_cpu_apart() {
    let share = |kind: &str, permille| CpuShare {
        task: 0,
        kind: kind.into(),
        label: kind.into(),
        title: String::new(),
        project: String::new(),
        permille,
    };
    let usage = CpuUsage {
        busy_permille: 900,
        cores: 8,
        sampled_ms: T0,
        shares: vec![
            share("masond", 100),
            share("task", 150),
            share("monitor", 50),
            share("other", 600),
        ],
    };
    let pct = coordinator_cpu_pct(&usage, T0);
    assert_eq!(pct, Some(25));
    let here = Here {
        hardware_id: Some("this-mac"),
        cpu_pct: pct,
    };
    let on = |id: Option<&str>| {
        let mut s = status(80, 1);
        if let Some(id) = id {
            s["hardware_id"] = json!(id);
        }
        run(vec![(0, answered(s.clone())), (5, answered(s))], here)
    };
    let same = on(Some("this-mac"));
    assert_eq!(same["hours"][0]["coord_cpu_mean"], 25.0);
    assert_eq!(same["hours"][0]["other_cpu_mean"], 40.0);
    for other in [on(Some("another-mac")), on(None)] {
        assert_eq!(other["hours"][0]["coord_cpu_mean"], Value::Null);
    }
}

#[test]
fn the_slowdown_detector_ignores_node_load() {
    let now = T0;
    let day = 24 * HOUR;
    // The same rise, under a node's series and under one the detector reads.
    let rising = |series: String| -> Vec<TimingSample> {
        (0..8 * 24)
            .map(|h| {
                let at = now - 8 * day + h * HOUR + 1;
                TimingSample {
                    at,
                    project: String::new(),
                    series: series.clone(),
                    key: NID.into(),
                    value: if at < now - day { 600_000 } else { 6_000_000 },
                }
            })
            .collect()
    };
    let th = Thresholds::default();
    assert_eq!(slowdowns(&rising("step".into()), now, &th).len(), 1);
    let node = rising(format!("{NODE_SERIES_PREFIX}swap_mb_peak"));
    assert!(slowdowns(&node, now, &th).is_empty());
}
