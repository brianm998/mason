// SPDX-License-Identifier: GPL-3.0-or-later

//! #3115 (R2): the reconcile cuts a completed run's hold to 0 (no floor of 1), releases a
//! holder that names no run once the orphan window has passed, and raises one alert when the
//! broker's runner units and the reconcile's holds differ for two passes. No clock is read:
//! times are passed as numbers.

use mason_daemon::cpu::FakeCpu;
use mason_daemon::remote::{
    reconcile_plan, shrink_adopted, Grant, HoldRef, HoldTarget, OwnJobs, ReconcileEnv, Reconciler,
    RemoteHold,
};
use mason_daemon::sched::{Broker, OtherJobs};
use std::collections::{BTreeMap, BTreeSet};

fn broker(dir: &std::path::Path) -> std::sync::Arc<Broker> {
    std::fs::create_dir_all(dir).unwrap();
    let cfg = mason_daemon::sched::parse_resource_cfg("[pools]\ngha = 20\n").unwrap();
    Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        10,
        FakeCpu::new(0),
        &mason_daemon::providers::default_accounts(),
    )
    .unwrap()
}

fn lease(b: &std::sync::Arc<Broker>, n: u32) -> Grant {
    Grant::of(
        b.acquire(
            mason_core::TaskId(1),
            "#1 test step",
            mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
            mason_scheduler::Needs::of(&[("gha", n)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap(),
    )
}

struct Env {
    holds: Vec<HoldRef>,
    completed: BTreeSet<u64>,
}

impl ReconcileEnv for Env {
    fn holds(&self) -> Vec<HoldRef> {
        self.holds.clone()
    }
    fn records(&self, _full: bool) -> BTreeSet<u64> {
        BTreeSet::new()
    }
    fn cancel(&self, _repo: &str, _run: u64) -> Option<String> {
        None
    }
    fn completed(&self, runs: &[u64]) -> BTreeSet<u64> {
        runs.iter()
            .copied()
            .filter(|r| self.completed.contains(r))
            .collect()
    }
}

fn hold_ref(run_id: Option<u64>, g: &Grant) -> HoldRef {
    HoldRef {
        run_id,
        label: "#1 test step".into(),
        units: g.units(),
        target: HoldTarget::Lease(g.clone()),
    }
}

#[test]
fn a_completed_run_is_cut_to_zero_units() {
    let dir = tempfile::tempdir().unwrap();
    let b = broker(dir.path());
    let g = lease(&b, 3);
    let holds = vec![hold_ref(Some(7), &g)];
    // The plan: a completed run wants 0.
    let own = BTreeMap::from([(
        7,
        OwnJobs {
            jobs_read: true,
            completed: true,
            ..Default::default()
        },
    )]);
    let plan = reconcile_plan(
        &holds,
        &own,
        &BTreeSet::new(),
        &mut BTreeMap::new(),
        true,
        1000,
        0,
    );
    assert_eq!(plan.shrink.len(), 1);
    assert_eq!(plan.shrink[0].want["gha"], 0);
    assert_eq!(plan.held, 0);
    // The pass: GitHub's live list lacks run 7, and GitHub says it is completed.
    let env = Env {
        holds,
        completed: BTreeSet::from([7]),
    };
    let mut other = OtherJobs::default();
    let mut r = Reconciler::with_grace(1000);
    r.pass(&b, &BTreeMap::new(), &mut other, true, &env, 10);
    assert_eq!(b.used("gha"), 0);
}

#[test]
fn an_adopted_hold_shrinks_to_zero_when_its_run_ends() {
    let dir = tempfile::tempdir().unwrap();
    let b = broker(dir.path());
    let record = dir.path().join("run1.remote");
    std::fs::write(&record, "ref=r\nsha=abc\nrun_id=55\n").unwrap();
    let hold = RemoteHold {
        key: "run1".into(),
        label: "run1".into(),
        units: BTreeMap::from([("gha".to_string(), 2)]),
        record,
        kind: "check".into(),
        ..Default::default()
    };
    assert!(b.adopt_out_remote(&hold));
    assert_eq!(b.used("gha"), 2);
    // GitHub has finished both of the run's jobs (the record has no shards: one).
    shrink_adopted(&b, &BTreeMap::from([(55, 1)]));
    assert_eq!(b.used("gha"), 0);
}

#[test]
fn a_holder_without_a_run_id_is_released_after_the_orphan_window() {
    let dir = tempfile::tempdir().unwrap();
    let b = broker(dir.path());
    let g = lease(&b, 2);
    let env = Env {
        holds: vec![hold_ref(None, &g)],
        completed: BTreeSet::new(),
    };
    let mut r = Reconciler::with_grace(1000);
    r.orphan_ms = 5000;
    let mut other = OtherJobs::default();
    r.pass(&b, &BTreeMap::new(), &mut other, true, &env, 100);
    r.pass(&b, &BTreeMap::new(), &mut other, true, &env, 5000);
    assert_eq!(b.used("gha"), 2, "still inside the window");
    r.pass(&b, &BTreeMap::new(), &mut other, true, &env, 5101);
    assert_eq!(b.used("gha"), 0);
}

#[test]
fn a_broker_and_reconcile_mismatch_raises_one_alert() {
    let dir = tempfile::tempdir().unwrap();
    let b = broker(dir.path());
    // The broker holds 4 units that no hold the reconcile knows names.
    let _stray = lease(&b, 4);
    let env = Env {
        holds: vec![],
        completed: BTreeSet::new(),
    };
    let mut r = Reconciler::with_grace(1000);
    let mut other = OtherJobs::default();
    let v1 = r.pass(&b, &BTreeMap::new(), &mut other, true, &env, 10);
    assert!(v1.holder_mismatch.is_none(), "one pass is not enough");
    let v2 = r.pass(&b, &BTreeMap::new(), &mut other, true, &env, 20);
    let text = v2.holder_mismatch.expect("two passes raise it");
    assert!(text.contains("4 runner units"), "{text}");
}
