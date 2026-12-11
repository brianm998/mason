// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2269: a landed fix for a slowdown is judged against the baseline from before the
//! regression. Back within 10% is `recovered`; a third of the gap or more is `partial` and files
//! one new slowdown finding for what is left; less is `no_change` and files a revert proposal.
//! No timing assertions.

use crate::support;
use mason_core::introspect::{baseline_key, TimingSample};
use mason_core::*;
use mason_daemon::daemon::now_ms;
use mason_daemon::{introspect, Daemon};
use mason_store::FindingRow;
use std::sync::Arc;
use support::lw::*;
use support::*;

const LANDING: &str = "mode = \"direct\"\nwindow = \"0s\"\n";
const MIN: u64 = 60_000;

/// A landed fix for a `step:test` slowdown found at 40 min over a 20 min baseline, with six
/// values of `after` minutes since it landed. Returns the finding's id and the task.
fn seed(w: &W, after_min: u64) -> (u64, TaskId) {
    let d = &w.d;
    let t = w.task("The fix", &[("fix.txt", "x\n")]);
    wait_for("the fix to land", 60, || w.landed(t));
    let id = d
        .store
        .add_finding(&FindingRow {
            rule: "slowdown".into(),
            subject: "step:test".into(),
            project: "scratch".into(),
            metric: "duration_median_ms".into(),
            title: "Slower step `test`".into(),
            task: t.0,
            before_num: (40 * MIN) as f64,
            before_den: 1.0,
            before_n: 12,
            at: 1,
            source_keys: baseline_key((20 * MIN) as f64),
            ..Default::default()
        })
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let rows: Vec<(String, TimingSample)> = (0..6)
        .map(|i| {
            (
                format!("step:test:seed:{i}"),
                TimingSample {
                    at: now_ms() + i,
                    project: "scratch".into(),
                    series: "step".into(),
                    key: "test".into(),
                    value: after_min * MIN,
                },
            )
        })
        .collect();
    d.store.add_timing_samples(&rows).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    (id, t)
}

fn row(d: &Arc<Daemon>, id: u64) -> FindingRow {
    d.store
        .findings()
        .unwrap()
        .into_iter()
        .find(|f| f.id == id)
        .unwrap()
}

#[test]
fn a_duration_back_to_baseline_is_recovered_without_a_halving() {
    let w = world(LANDING, &[]);
    let (id, _) = seed(&w, 22);
    let out = introspect::close_loops(&w.d);
    assert_eq!(out[0]["verdict"], "recovered", "{out:?}");
    assert!(out[0].get("revert_proposal").is_none());
    assert_eq!(row(&w.d, id).verdict, "recovered");
}

#[test]
fn halfway_is_partial_and_files_one_finding_for_the_rest() {
    let w = world(LANDING, &[]);
    let (id, t) = seed(&w, 30);
    let out = introspect::close_loops(&w.d);
    assert_eq!(out[0]["verdict"], "partial", "{out:?}");
    assert!(out[0]["remaining_finding"].as_u64().is_some(), "{out:?}");
    assert!(out[0].get("revert_proposal").is_none());
    assert_eq!(row(&w.d, id).verdict, "partial");
    let open: Vec<FindingRow> =
        w.d.store
            .findings()
            .unwrap()
            .into_iter()
            .filter(|f| f.verdict.is_empty())
            .collect();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].rule, "slowdown");
    assert_eq!(open[0].subject, "step:test");
    assert!(open[0].title.contains(&format!("#{}", t.0)));
    assert_eq!(open[0].before_num, (30 * MIN) as f64);
    // A second pass files nothing more.
    assert!(introspect::close_loops(&w.d)
        .iter()
        .all(|l| l["finding"] != id));
}

#[test]
fn flat_is_no_change_and_proposes_a_revert() {
    let w = world(LANDING, &[]);
    let (id, t) = seed(&w, 40);
    let out = introspect::close_loops(&w.d);
    assert_eq!(out[0]["verdict"], "no_change", "{out:?}");
    assert!(out[0]["revert_proposal"].as_u64().is_some(), "{out:?}");
    assert_eq!(row(&w.d, id).verdict, "no_change");
    let reverts =
        w.d.store
            .proposals()
            .unwrap()
            .iter()
            .filter_map(|p| w.d.world().unwrap().tasks.get(&TaskId(p.task)).cloned())
            .filter(|x| {
                x.title
                    .starts_with(&format!("Revert or replace the fix from #{}", t.0))
            })
            .count();
    assert_eq!(reverts, 1);
}
