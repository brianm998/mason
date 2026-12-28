// SPDX-License-Identifier: GPL-3.0-or-later

//! The `landing` section of `mason report` (s3759): batch rows with fixed times written to a
//! store, land step runs fed to the collector as events. No clock is read or asserted.

use mason_core::{Entry, Event, EventKind, Next, Priority, ProjectId, Route, State, TaskId};
use mason_core::{Timestamp, TrustSource};
use mason_daemon::report::{Collector, Rows};
use mason_daemon::{batch_suite, report_landing};
use mason_protocol::RedTest;
use mason_store::Store;
use serde_json::{json, Value};

const MIN: u64 = 60_000;
/// The end of the report's window: "now".
const NOW: u64 = 200 * MIN;

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("t.db")).unwrap();
    (dir, s)
}

/// A batch of project `p` formed at `at` minutes, with `(step, from, to)` entries; `end` is
/// `(phase, finished at)`, or `None` for a batch still open in its last step.
fn batch(
    s: &Store,
    tasks: &str,
    at: u64,
    steps: &[(&str, u64, u64)],
    end: Option<(&str, u64)>,
) -> u64 {
    let id = s.add_batch("p", tasks, at * MIN).unwrap();
    for (i, (step, from, to)) in steps.iter().enumerate() {
        s.add_batch_step(id, step, 1, from * MIN).unwrap();
        if end.is_some() || i + 1 < steps.len() {
            s.end_batch_step(id, "done", to * MIN).unwrap();
        }
    }
    if let Some((phase, finished)) = end {
        s.set_batch(id, phase, "", "", "", "", true, finished * MIN)
            .unwrap();
    }
    id
}

/// The report's `landing` entry for `p`, with one land step per `(from, to)` in minutes (task
/// ids count from 0); `to` of `None` is a land step still open.
fn landing(s: &Store, lands: &[(u64, Option<u64>)]) -> Value {
    let ev = |at: u64, kind| Event {
        at: Timestamp(at * MIN),
        kind,
    };
    let mut events = vec![ev(
        0,
        EventKind::ProjectRegistered {
            project: ProjectId(1),
            name: "p".into(),
        },
    )];
    for (task, (from, to)) in lands.iter().enumerate() {
        let task = TaskId(task as u64);
        events.push(ev(
            0,
            EventKind::TaskFiled {
                project: ProjectId(1),
                title: "t".into(),
                body: String::new(),
                priority: Priority::Normal,
                trust: TrustSource::Owner,
                explored: true,
                proposed: false,
                blockers: vec![],
                not_before: None,
            },
        ));
        events.push(ev(
            *from,
            EventKind::Admitted {
                task,
                entry: Some(Entry {
                    def: "d".into(),
                    step: "land".into(),
                    state: State::Landing,
                    route: Route::Explore,
                }),
            },
        ));
        if let Some(to) = to {
            events.push(ev(
                *to,
                EventKind::StepSucceeded {
                    task,
                    next: Some(Next {
                        step: String::new(),
                        state: State::Landed,
                    }),
                },
            ));
        }
    }
    // The reducer's clock only goes forward: feed them in time order.
    events.sort_by_key(|e| e.at.0);
    let mut c = Collector::new(0, NOW);
    for e in &events {
        c.feed(e);
    }
    let rows = Rows {
        landing: report_landing::read(s, None, 0, NOW),
        ..Default::default()
    };
    c.finish(&rows, None)["landing"]["p"].clone()
}

/// `(step, own minutes, behind minutes, total minutes)` of every row.
fn rows(v: &Value) -> Vec<(String, u64, u64, u64)> {
    let m = |x: &Value| x.as_u64().unwrap() / MIN;
    v["land_steps"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["step"].as_str().unwrap().to_string(),
                m(&r["own_ms"]),
                m(&r["behind_ms"]),
                m(&r["total_ms"]),
            )
        })
        .collect()
}

fn row(step: &str, own: u64, behind: u64, total: u64) -> (String, u64, u64, u64) {
    (step.into(), own, behind, total)
}

#[test]
fn a_land_step_is_split_into_its_own_batch_and_the_batch_it_waited_behind() {
    let (_dir, s) = store();
    batch(
        &s,
        "9",
        0,
        &[("suites", 0, 40), ("promoting", 40, 45)],
        Some(("landed", 45)),
    );
    // The task's own batch forms while the other one is still promoting.
    batch(
        &s,
        "0",
        42,
        &[("lint", 42, 60), ("suites", 60, 95), ("promoting", 95, 100)],
        Some(("landed", 100)),
    );
    let v = landing(&s, &[(10, Some(100))]);
    assert_eq!(v["land_steps"]["count"], 1, "{v:#}");
    assert_eq!(v["land_steps"]["mean_ms"], 90 * MIN);
    assert_eq!(v["land_steps"]["median_ms"], 90 * MIN);
    assert_eq!(
        rows(&v),
        [
            row("lint", 18, 0, 18),
            row("suites", 35, 30, 65),
            row("promoting", 5, 2, 7),
        ],
        "{v:#}"
    );
    assert_eq!(v["land_steps"]["not_landed_ms"], 0);
}

#[test]
fn the_rows_add_up_to_the_land_time_with_gaps_named() {
    let (_dir, s) = store();
    // Failed, with a hole between its steps.
    batch(
        &s,
        "0",
        10,
        &[("lint", 10, 20), ("suites", 25, 30)],
        Some(("failed", 30)),
    );
    // Stored no steps.
    batch(&s, "0", 40, &[], Some(("landed", 50)));
    // Still open: counts up to now.
    batch(&s, "0", 60, &[("suites", 60, 0)], None);
    // Two land steps, the second still open: 80 and 160 minutes.
    let v = landing(&s, &[(0, Some(80)), (40, None)]);
    let l = &v["land_steps"];
    assert_eq!(l["count"], 2, "{v:#}");
    assert_eq!(l["total_ms"], 240 * MIN);
    assert_eq!(l["mean_ms"], 120 * MIN);
    let got = rows(&v);
    assert_eq!(got.iter().map(|r| r.3).sum::<u64>(), 240, "{v:#}");
    // Task 1 is in no batch, so what task 0 spends in its own, task 1 waits behind.
    assert_eq!(
        got,
        [
            row("lint", 10, 0, 10),
            row("suites", 25, 140, 165),
            row("no_step", 5, 0, 5),
            row("not_recorded", 10, 10, 20),
            row("no_batch", 0, 0, 40),
        ],
        "{v:#}"
    );
    // The failed batch: 20 of 240 minutes.
    assert_eq!(l["not_landed_ms"], 20 * MIN);
    assert_eq!(l["not_landed_percent"], 8.3);
    assert_eq!(l["open_batch_ms"], 160 * MIN);
    assert_eq!(v["batches"]["total"], 3);
    assert_eq!(v["batches"]["steps_not_recorded"], 1);
    assert_eq!(v["batches"]["segments_not_recorded"], 3);
}

#[test]
fn suite_phases_are_summed_by_host_and_an_unknown_phase_is_shown() {
    let (_dir, s) = store();
    let a = batch(&s, "1", 0, &[], Some(("landed", 10)));
    let b = batch(&s, "2", 10, &[], Some(("landed", 20)));
    for (id, ms) in [(a, 4), (b, 6)] {
        let round = format!("b{id}-r1");
        batch_suite::segment(&s, &round, "cargo", "wait", MIN, None);
        batch_suite::segment(
            &s,
            &round,
            "cargo",
            "run",
            ms * MIN,
            Some("ran on node marmot (arm64)"),
        );
    }
    batch_suite::segment(&s, &format!("b{a}-r1"), "cargo", "teleport", 3 * MIN, None);
    let v = landing(&s, &[]);
    let phase = |n: u64, total: u64, median: u64| json!({"segments": n, "total_ms": total * MIN, "median_ms": median * MIN});
    assert_eq!(
        v["suites"],
        json!([
            {"suite": "cargo", "host": null, "segments": 3,
             "phases": {"teleport": phase(1, 3, 3), "wait": phase(2, 2, 1)}},
            {"suite": "cargo", "host": "marmot", "segments": 2,
             "phases": {"run": phase(2, 10, 5)}},
        ]),
        "{v:#}"
    );
    assert_eq!(v["batches"]["segments_not_recorded"], 0);
    assert_eq!(v["land_steps"]["count"], 0);
    assert_eq!(v["land_steps"]["mean_ms"], Value::Null);
}

#[test]
fn red_tests_are_tallied_by_outcome() {
    let (_dir, s) = store();
    let a = batch(&s, "1", 0, &[], Some(("landed", 10)));
    let b = batch(&s, "2", 10, &[], Some(("parked", 20)));
    let reds = |id: u64, list: &[(&str, &str, &str)]| {
        let rows: Vec<_> = list
            .iter()
            .map(|(name, outcome, base)| {
                let red = RedTest {
                    suite: "cargo".into(),
                    name: (*name).into(),
                    outcome: (*outcome).into(),
                    base: (*base).into(),
                    // "one" passed somewhere else than it failed, in both batches (#3876).
                    rerun_system: if *name == "one" {
                        "other".into()
                    } else {
                        String::new()
                    },
                    ..Default::default()
                };
                let detail = serde_json::to_string(&red).unwrap();
                ("cargo".to_string(), red.name, detail)
            })
            .collect();
        s.edit_batch_red_tests(id, move |_| rows).unwrap();
    };
    reds(
        a,
        &[
            ("one", "flaky", "not_run"),
            ("two", "excused", "red"),
            ("three", "unresolved", "green"),
        ],
    );
    reds(
        b,
        &[
            ("one", "flaky", "not_run"),
            ("four", "parked", "green"),
            ("five", "parked", "green"),
            // A red of a `warn` test group.
            ("six", "warned", "not_run"),
        ],
    );
    let v = landing(&s, &[]);
    let n = |tests: u64, batches: u64| json!({"tests": tests, "batches": batches});
    assert_eq!(
        v["red_tests"],
        json!({"flaky": n(2, 2), "base_red": n(1, 1), "parked": n(2, 1),
               "excused": n(0, 0), "warned": n(1, 1), "unresolved": n(1, 1),
               "batches_with_reds": 2,
               "passed_on_another_system": 2}),
        "{v:#}"
    );
}
