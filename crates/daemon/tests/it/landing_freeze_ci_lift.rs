// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing base-red freeze lifts when CI is green on a later base commit in the jobs that
//! cover the failing suite (task 3005); the fix task is never read.

use crate::support::*;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::*;
use mason_daemon::base_red_lift::{lift_base_red, with_trailer};
use mason_daemon::ci_watch::Source;
use mason_daemon::Daemon;
use std::sync::Arc;

/// One finished run at `sha` with one job.
struct Ci {
    says: &'static str,
    sha: String,
}

fn ci(says: &'static str, sha: &str) -> Ci {
    Ci {
        says,
        sha: sha.into(),
    }
}

impl Source for Ci {
    fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(vec![ActionsRun {
            id: 9,
            workflow: "CI".into(),
            sha: self.sha.clone(),
            url: "https://github.com/o/r/actions/runs/9".into(),
            created_ms: 9000,
            conclusion: Some(self.says.into()),
            event: "push".into(),
        }])
    }
    fn jobs(&self, _: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![ActionsJob {
            id: 90,
            name: "windows".into(),
            conclusion: Some(self.says.into()),
            status: "completed".into(),
        }])
    }
    fn log_tail(&self, _: u64) -> Option<String> {
        None
    }
}

fn start() -> (Scratch, Arc<Daemon>, ProjectId) {
    let s = Scratch::new("true", happy_script());
    let d = s.start_with(|c| c.max_concurrent = 0);
    let pid = d.project_id_by_name("scratch").unwrap();
    (s, d, pid)
}

/// The commit a freeze began on, and a base commit made on it.
fn moved(s: &Scratch) -> (String, String) {
    let old = tip_of(&s.repo, "origin/main").trim().to_string();
    let new = sh(
        &s.repo,
        &[
            "commit-tree",
            "origin/main^{tree}",
            "-p",
            &old,
            "-m",
            "moved",
        ],
    );
    (old, new.trim().to_string())
}

fn freeze(d: &Arc<Daemon>, on: &str, fix: Option<u64>) {
    let reason = with_trailer("after batch #1 found the base red", on, &["windows".into()]);
    d.store.set_freeze("scratch", &reason, fix, 1000).unwrap();
}

#[test]
fn a_base_red_freeze_lifts_when_ci_is_green_on_a_later_base_commit() {
    let (s, d, pid) = start();
    let (old, new) = moved(&s);
    freeze(&d, &old, None);
    // The base has not moved: nothing lifts, however green.
    assert!(lift_base_red(&d, pid, &ci("success", &old), &old).is_none());
    assert_eq!(d.store.freezes().unwrap().len(), 1);
    let note = lift_base_red(&d, pid, &ci("success", &new), &new).expect("lifted");
    assert!(
        note.contains(&new) && note.contains("actions/runs/9"),
        "{note}"
    );
    assert!(d.store.freezes().unwrap().is_empty());
}

#[test]
fn a_base_red_freeze_holds_while_ci_on_the_new_base_is_still_red() {
    let (s, d, pid) = start();
    let (old, new) = moved(&s);
    freeze(&d, &old, None);
    assert!(lift_base_red(&d, pid, &ci("failure", &new), &new).is_none());
    assert_eq!(d.store.freezes().unwrap().len(), 1);
}

#[test]
fn a_freeze_on_a_parked_fix_task_lifts_when_the_base_is_green() {
    let (s, d, pid) = start();
    let (old, new) = moved(&s);
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: "Some other task".into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    let id = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(task.0),
            _ => None,
        })
        .unwrap();
    let before = d.world().unwrap().tasks.get(&TaskId(id)).unwrap().state;
    freeze(&d, &old, Some(id));
    assert!(lift_base_red(&d, pid, &ci("success", &new), &new).is_some());
    assert!(d.store.freezes().unwrap().is_empty());
    let after = d.world().unwrap().tasks.get(&TaskId(id)).unwrap().state;
    assert_eq!(before, after);
}
