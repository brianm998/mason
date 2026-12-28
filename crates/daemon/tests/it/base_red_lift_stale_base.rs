// SPDX-License-Identifier: GPL-3.0-or-later

//! A base-red freeze lifts only on a base that contains the commit that was red: a stale base
//! branch, from before that commit, is green without the freeze's cause being fixed. A red
//! commit that is no longer on the base branch does not hold for ever. Real git; the suite run
//! is a probe, and no timing is asserted.

use crate::support::*;
use mason_core::*;
use mason_daemon::base_red_lift::{
    lift_base_red_with, retesting, spawn_fix_gone, spawn_lift_probed, with_trailer_suites, NoCi,
    SuiteProbe,
};
use mason_daemon::Daemon;
use std::sync::{Arc, Mutex};

/// Green everywhere; it remembers the commits it was asked to run.
#[derive(Default)]
struct Green(Mutex<Vec<String>>);

impl SuiteProbe for Green {
    fn run(&self, _: &[String], base: &str) -> Result<String, String> {
        self.0.lock().unwrap().push(base.into());
        Ok("lint green in the lift run".into())
    }
}

struct World {
    s: Scratch,
    d: Arc<Daemon>,
    pid: ProjectId,
    /// The first commit of the base branch, where a stale local branch still is.
    stale: String,
    probe: Arc<Green>,
}

impl World {
    fn new() -> World {
        let s = Scratch::new("true", happy_script());
        let d = s.start_with(|c| c.max_concurrent = 0);
        let pid = d.project_id_by_name("scratch").unwrap();
        let stale = tip_of(&s.repo, "origin/main").trim().to_string();
        // Without the local base branch the daemon's own look asks for nothing beside the test.
        sh(&s.repo, &["checkout", "-q", "--detach"]);
        sh(&s.repo, &["branch", "-q", "-D", "main"]);
        World {
            s,
            d,
            pid,
            stale,
            probe: Arc::default(),
        }
    }

    /// Move the base branch by one commit: its new tip, fetched.
    fn push(&self, name: &str) -> String {
        self.s.push_files(&[(name, "1")], name);
        sh(&self.s.repo, &["fetch", "-q", "origin"]);
        sh(&self.s.repo, &["rev-parse", "origin/main"])
            .trim()
            .to_string()
    }

    /// A commit on `parent` that no branch has.
    fn side(&self, parent: &str) -> String {
        let tree = format!("{parent}^{{tree}}");
        sh(
            &self.s.repo,
            &["commit-tree", &tree, "-p", parent, "-m", "side"],
        )
        .trim()
        .to_string()
    }

    fn freeze(&self, red: &str, fix: Option<u64>) {
        let reason = with_trailer_suites("base red", red, &[], &["lint".into()]);
        self.d
            .store
            .set_freeze("scratch", &reason, fix, 1000)
            .unwrap();
    }

    fn frozen(&self) -> bool {
        !self.d.store.freezes().unwrap().is_empty()
    }

    /// Ask for a retest on `base` and let it finish: the commits run so far.
    fn lift(&self, base: &str) -> Vec<String> {
        spawn_lift_probed(&self.d, self.pid, base, Some(self.probe.clone()));
        self.ran()
    }

    fn ran(&self) -> Vec<String> {
        wait_for("the retest to be over", 300, || {
            !retesting(&self.d, self.pid)
        });
        self.probe.0.lock().unwrap().clone()
    }
}

#[test]
fn a_base_from_before_the_red_commit_proves_nothing() {
    let w = World::new();
    let red = w.push("red.txt");
    w.freeze(&red, None);
    assert_eq!(w.lift(&w.stale), [""; 0]);
    assert!(w.frozen());
    assert!(lift_base_red_with(&w.d, w.pid, &NoCi, &w.stale, w.probe.as_ref()).is_none());
    assert!(w.frozen());
    // Neither does a commit beside it.
    assert_eq!(w.lift(&w.side(&w.stale)), [""; 0]);
    assert!(w.frozen());
    // The branch moves on while the local one stays behind: its fetched tip is run instead.
    let fixed = w.push("fixed.txt");
    assert_eq!(w.lift(&w.stale), [fixed]);
    assert!(!w.frozen());
}

#[test]
fn a_red_commit_the_repository_does_not_have_is_answered_by_the_fetched_tip() {
    let w = World::new();
    let tip = w.push("moved.txt");
    w.freeze("1111111111111111111111111111111111111111", None);
    assert_eq!(w.lift(&w.stale), [tip]);
    assert!(!w.frozen());
}

#[test]
fn a_red_commit_rewritten_away_is_answered_by_the_fetched_tip() {
    let w = World::new();
    let red = w.side(&w.stale);
    w.freeze(&red, None);
    // The fetched tip is behind the red commit: it may only be old.
    assert_eq!(w.lift(&w.stale), [""; 0]);
    assert!(w.frozen());
    // It went on without the red commit.
    let tip = w.push("moved.txt");
    assert_eq!(w.lift(&w.stale), [tip]);
    assert!(!w.frozen());
}

#[test]
fn a_gone_fix_task_keeps_its_one_run_when_the_base_is_refused() {
    let w = World::new();
    let append = |kind| {
        w.d.store
            .append(Event {
                at: Timestamp(1),
                kind,
            })
            .unwrap()
    };
    append(EventKind::TaskFiled {
        project: w.pid,
        title: "Fix it".into(),
        body: String::new(),
        priority: Priority::Urgent,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    });
    let fix = *w.d.world().unwrap().tasks.keys().next().unwrap();
    append(EventKind::Canceled {
        task: fix,
        delete_branch: false,
    });
    w.freeze(&w.side(&w.stale), Some(fix.0));
    spawn_fix_gone(&w.d, w.pid, Some(w.probe.clone()));
    assert_eq!(w.ran(), [""; 0]);
    assert!(w.frozen());
    let tip = w.push("moved.txt");
    spawn_fix_gone(&w.d, w.pid, Some(w.probe.clone()));
    assert_eq!(w.ran(), [tip]);
    assert!(!w.frozen());
}
