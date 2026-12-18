// SPDX-License-Identifier: GPL-3.0-or-later

//! A base-red freeze on a suite with no CI job (lint) lifts when that suite is green on a newer
//! base commit (task 3178).

use crate::support::*;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::*;
use mason_daemon::base_red_lift::{
    lift_base_red, lift_base_red_with, parse_trailer_suites, with_trailer, with_trailer_suites,
    SuiteProbe,
};
use mason_daemon::ci_watch::Source;
use mason_daemon::Daemon;
use std::cell::RefCell;
use std::sync::Arc;

const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";

/// A probe with a fixed answer that remembers what it was asked.
struct Probe {
    green: bool,
    asked: RefCell<Vec<(Vec<String>, String)>>,
}

impl Probe {
    fn new(green: bool) -> Self {
        Probe {
            green,
            asked: RefCell::new(vec![]),
        }
    }
}

impl SuiteProbe for Probe {
    fn run(&self, suites: &[String], base: &str) -> Result<String, String> {
        self.asked.borrow_mut().push((suites.to_vec(), base.into()));
        if self.green {
            Ok("lint green in the lift run".into())
        } else {
            Err("lint red".into())
        }
    }
}

/// CI with one finished green run at `NEW` holding a `windows` job.
struct Ci;

impl Source for Ci {
    fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(vec![ActionsRun {
            id: 9,
            workflow: "CI".into(),
            sha: NEW.into(),
            url: "https://github.com/o/r/actions/runs/9".into(),
            created_ms: 9000,
            conclusion: Some("success".into()),
            event: "push".into(),
        }])
    }
    fn jobs(&self, _: u64) -> Result<Vec<ActionsJob>, String> {
        Ok(vec![ActionsJob {
            id: 90,
            name: "windows".into(),
            conclusion: Some("success".into()),
            status: "completed".into(),
        }])
    }
    fn log_tail(&self, _: u64) -> Option<String> {
        None
    }
}

/// A source that must not be asked (a freeze with no CI globs).
struct NoCi;

impl Source for NoCi {
    fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
        Err("no CI".into())
    }
    fn jobs(&self, _: u64) -> Result<Vec<ActionsJob>, String> {
        Err("no CI".into())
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

fn freeze(d: &Arc<Daemon>, reason: &str) {
    d.store.set_freeze("scratch", reason, None, 1000).unwrap();
}

#[test]
fn a_lint_only_freeze_lifts_when_lint_is_green_on_a_newer_base() {
    let (_s, d, pid) = start();
    let reason = with_trailer_suites("after batch #1 found the base red", OLD, &[], &["lint".into()]);
    let (sha, globs, suites) = parse_trailer_suites(&reason).unwrap();
    assert_eq!((sha.as_str(), globs.len(), suites), (OLD, 0, vec!["lint".to_string()]));
    freeze(&d, &reason);
    let probe = Probe::new(true);
    // The base has not moved: nothing runs, nothing lifts.
    assert!(lift_base_red_with(&d, pid, &NoCi, OLD, &probe).is_none());
    assert!(probe.asked.borrow().is_empty());
    assert_eq!(d.store.freezes().unwrap().len(), 1);
    let note = lift_base_red_with(&d, pid, &NoCi, NEW, &probe).expect("lifted");
    assert!(note.contains(NEW) && note.contains(OLD) && note.contains("lint"), "{note}");
    assert_eq!(probe.asked.borrow().as_slice(), [(vec!["lint".to_string()], NEW.to_string())]);
    assert!(d.store.freezes().unwrap().is_empty());
}

#[test]
fn a_lint_freeze_stays_while_lint_is_red_on_the_new_base() {
    let (_s, d, pid) = start();
    let reason = with_trailer_suites("after batch #1 found the base red", OLD, &[], &["lint".into()]);
    freeze(&d, &reason);
    let probe = Probe::new(false);
    assert!(lift_base_red_with(&d, pid, &NoCi, NEW, &probe).is_none());
    assert_eq!(probe.asked.borrow().len(), 1);
    assert_eq!(d.store.freezes().unwrap().len(), 1);
}

#[test]
fn a_freeze_with_ci_jobs_still_lifts_by_ci() {
    let (_s, d, pid) = start();
    let reason = with_trailer("after batch #1 found the base red", OLD, &["windows".into()]);
    freeze(&d, &reason);
    // No probe is consulted for a freeze with no suites.
    let probe = Probe::new(false);
    assert!(lift_base_red_with(&d, pid, &Ci, NEW, &probe).is_some());
    assert!(probe.asked.borrow().is_empty());
    assert!(d.store.freezes().unwrap().is_empty());
    // And the CI-only entry point is unchanged.
    freeze(&d, &reason);
    assert!(lift_base_red(&d, pid, &Ci, NEW).is_some());
}
