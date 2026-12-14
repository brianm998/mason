// SPDX-License-Identifier: GPL-3.0-or-later

//! s2699 (decision 2474): a base-CI freeze that names a fix task which was canceled does not stay
//! pinned to it. The watch lets the job go, takes up an open task that already names the job (or
//! files a new fix), and the freeze names that one, the only task landing lets through. The fake
//! host is the one of `ci_watch.rs`; the clock is a parameter of a pass, so nothing waits.

use crate::support;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::ci_watch::Rules;
use mason_core::*;
use mason_daemon::ci_watch::{pass, Source};
use mason_daemon::Daemon;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use support::*;

/// The base branch as the host reports it, edited between passes.
#[derive(Default)]
struct Base {
    runs: Mutex<Vec<ActionsRun>>,
    jobs: Mutex<BTreeMap<u64, Vec<ActionsJob>>>,
}

impl Base {
    /// A run of the `CI` workflow's gate on commit `sha`.
    fn gate(&self, id: u64, sha: &str, conclusion: &str) {
        self.runs.lock().unwrap().insert(
            0,
            ActionsRun {
                id,
                workflow: "CI".into(),
                sha: sha.into(),
                url: format!("https://github.com/o/r/actions/runs/{id}"),
                created_ms: id * 1000,
                conclusion: Some(conclusion.into()),
                event: "push".into(),
            },
        );
        self.jobs.lock().unwrap().insert(
            id,
            vec![ActionsJob {
                id: id * 10,
                name: "pr-gate".into(),
                conclusion: Some(conclusion.into()),
                status: "completed".into(),
            }],
        );
    }
}

impl Source for Base {
    fn runs(&self, _branch: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(self.runs.lock().unwrap().clone())
    }
    fn jobs(&self, run: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(self
            .jobs
            .lock()
            .unwrap()
            .get(&run)
            .cloned()
            .unwrap_or_default())
    }
    fn log_tail(&self, job: u64) -> Option<String> {
        Some(format!("log of job {job}\nstatic checks: HTTP 429"))
    }
    fn annotations(&self, _job: u64) -> Option<String> {
        None
    }
}

fn rules() -> Rules {
    Rules {
        workflows: vec![],
        exclude: vec![],
        gate: Some("CI/pr-gate".into()),
        agreement: 2,
        red_ticket_after_ms: 3 * 3_600_000,
        max_open_auto: 5,
        freeze_on_gate: true,
        auto_approve: false,
        auto_approve_max: 5,
        auto_revert: false,
        dry_run: true,
        max_reverts_per_day: 1,
    }
}

fn start() -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", happy_script());
    // Nothing is admitted, so a filed task stays open.
    let d = s.start_with(|c| c.max_concurrent = 0);
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

fn tasks(d: &Arc<Daemon>) -> Vec<Task> {
    d.world().unwrap().tasks.values().cloned().collect()
}

fn fix_of_freeze(d: &Arc<Daemon>) -> Option<u64> {
    let f = d.store.freezes().unwrap();
    assert_eq!(f.len(), 1, "one freeze: {f:?}");
    f[0].fix_task
}

/// The gate goes green, then red: the watch files fix task A and freezes naming it. A is
/// canceled and the gate is red again on the same commit.
fn frozen_on_a_canceled_fix(d: &Arc<Daemon>, pid: ProjectId, b: &Base, r: &Rules) -> u64 {
    b.gate(1, "aaaa", "success");
    pass(d, pid, r, b, 10_000).unwrap();
    b.gate(2, "bbbb", "failure");
    pass(d, pid, r, b, 20_000).unwrap();
    let a = fix_of_freeze(d).expect("the freeze names the filed fix");
    d.emit(EventKind::Canceled {
        task: TaskId(a),
        delete_branch: false,
    })
    .unwrap();
    b.gate(3, "bbbb", "failure");
    a
}

#[test]
fn an_open_task_naming_the_job_replaces_the_canceled_fix() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    let a = frozen_on_a_canceled_fix(&d, pid, &b, &r);
    let other = file_task(&d, "CI/pr-gate red on develop from Maven Central 429s");
    pass(&d, pid, &r, &b, 30_000).unwrap();
    assert_eq!(fix_of_freeze(&d), Some(other.0), "not the canceled #{a}");
    // No duplicate was filed: the canceled fix and the open task are all there is.
    assert_eq!(tasks(&d).len(), 2, "{:?}", tasks(&d));
    // And it stays that way on the next pass.
    pass(&d, pid, &r, &b, 40_000).unwrap();
    assert_eq!(fix_of_freeze(&d), Some(other.0));
    assert_eq!(tasks(&d).len(), 2);
}

#[test]
fn with_no_task_naming_the_job_a_new_fix_is_filed() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    let a = frozen_on_a_canceled_fix(&d, pid, &b, &r);
    pass(&d, pid, &r, &b, 30_000).unwrap();
    let fix = fix_of_freeze(&d).expect("a fix is named");
    assert_ne!(fix, a, "the canceled task no longer holds the freeze");
    let t = tasks(&d)
        .into_iter()
        .find(|t| t.id.0 == fix)
        .expect("the new fix is a task");
    assert!(!t.state.is_terminal(), "{t:?}");
    assert!(t.title.contains("CI/pr-gate"), "{}", t.title);
    // One new fix, not one per pass.
    pass(&d, pid, &r, &b, 40_000).unwrap();
    assert_eq!(fix_of_freeze(&d), Some(fix));
    assert_eq!(tasks(&d).len(), 2);
}

#[test]
fn a_canceled_fix_whose_job_goes_green_lifts_the_freeze() {
    let (_s, d, pid) = start();
    let (b, r) = (Base::default(), rules());
    frozen_on_a_canceled_fix(&d, pid, &b, &r);
    b.gate(4, "cccc", "success");
    pass(&d, pid, &r, &b, 30_000).unwrap();
    assert!(d.store.freezes().unwrap().is_empty());
    assert_eq!(tasks(&d).len(), 1, "nothing new was filed");
}
