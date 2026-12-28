// SPDX-License-Identifier: GPL-3.0-or-later

//! A base-red freeze on a suite with no CI job (lint) lifts when that suite is green on a newer
//! base commit (task 3178).

use crate::support::lw::*;
use crate::support::*;
use mason_adapters::github::{ActionsJob, ActionsRun};
use mason_core::*;
use mason_daemon::base_red_lift::{
    lift_base_red, lift_base_red_with, parse_trailer_suites, retesting, spawn_fix_gone, spawn_lift,
    spawn_lift_probed, spawn_suite_lift, with_trailer, with_trailer_suites, Asked, SuiteProbe,
};
use mason_daemon::ci_watch::Source;
use mason_daemon::Daemon;
use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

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

/// CI with one finished green run at `sha` holding a `windows` job.
struct Ci {
    sha: String,
}

impl Source for Ci {
    fn runs(&self, _: &str) -> Result<Vec<ActionsRun>, String> {
        Ok(vec![ActionsRun {
            id: 9,
            workflow: "CI".into(),
            sha: self.sha.clone(),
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

fn freeze(d: &Arc<Daemon>, reason: &str) {
    d.store.set_freeze("scratch", reason, None, 1000).unwrap();
}

#[test]
fn a_lint_only_freeze_lifts_when_lint_is_green_on_a_newer_base() {
    let (s, d, pid) = start();
    let (old, new) = moved(&s);
    let reason = with_trailer_suites(
        "after batch #1 found the base red",
        &old,
        &[],
        &["lint".into()],
    );
    let (sha, globs, suites) = parse_trailer_suites(&reason).unwrap();
    assert_eq!(
        (sha.as_str(), globs.len(), suites),
        (old.as_str(), 0, vec!["lint".to_string()])
    );
    freeze(&d, &reason);
    let probe = Probe::new(true);
    // The base has not moved: nothing runs, nothing lifts.
    assert!(lift_base_red_with(&d, pid, &NoCi, &old, &probe).is_none());
    assert!(probe.asked.borrow().is_empty());
    assert_eq!(d.store.freezes().unwrap().len(), 1);
    let note = lift_base_red_with(&d, pid, &NoCi, &new, &probe).expect("lifted");
    assert!(
        note.contains(&new) && note.contains(&old) && note.contains("lint"),
        "{note}"
    );
    assert_eq!(
        probe.asked.borrow().as_slice(),
        [(vec!["lint".to_string()], new.clone())]
    );
    assert!(d.store.freezes().unwrap().is_empty());
}

#[test]
fn a_lint_freeze_stays_while_lint_is_red_on_the_new_base() {
    let (s, d, pid) = start();
    let (old, new) = moved(&s);
    let reason = with_trailer_suites(
        "after batch #1 found the base red",
        &old,
        &[],
        &["lint".into()],
    );
    freeze(&d, &reason);
    let probe = Probe::new(false);
    assert!(lift_base_red_with(&d, pid, &NoCi, &new, &probe).is_none());
    assert_eq!(probe.asked.borrow().len(), 1);
    assert_eq!(d.store.freezes().unwrap().len(), 1);
}

#[test]
fn a_freeze_with_ci_jobs_still_lifts_by_ci() {
    let (s, d, pid) = start();
    let (old, new) = moved(&s);
    let reason = with_trailer(
        "after batch #1 found the base red",
        &old,
        &["windows".into()],
    );
    freeze(&d, &reason);
    // No probe is consulted for a freeze with no suites.
    let probe = Probe::new(false);
    assert!(lift_base_red_with(&d, pid, &Ci { sha: new.clone() }, &new, &probe).is_some());
    assert!(probe.asked.borrow().is_empty());
    assert!(d.store.freezes().unwrap().is_empty());
    // And the CI-only entry point is unchanged.
    freeze(&d, &reason);
    assert!(lift_base_red(&d, pid, &Ci { sha: new.clone() }, &new).is_some());
}

/// What a [`Gated`] probe is told to do.
enum Verdict {
    Green,
    Red,
    Panic,
}

/// A probe that says which commit it was asked to run, and answers when told.
struct Gated {
    started: Mutex<Sender<String>>,
    verdict: Mutex<Receiver<Verdict>>,
}

impl SuiteProbe for Gated {
    fn run(&self, _: &[String], base: &str) -> Result<String, String> {
        self.started.lock().unwrap().send(base.into()).unwrap();
        // The lock is let go before a panic, so that the probe can be asked again.
        let verdict = self.verdict.lock().unwrap().recv().unwrap();
        match verdict {
            Verdict::Green => Ok("lint green in the lift run".into()),
            Verdict::Red => Err("lint red".into()),
            Verdict::Panic => panic!("the probe broke"),
        }
    }
}

struct Gate {
    probe: Arc<Gated>,
    started: Receiver<String>,
    say: Sender<Verdict>,
}

impl Gate {
    fn new() -> Gate {
        let (started_tx, started) = channel();
        let (say, verdict) = channel();
        Gate {
            probe: Arc::new(Gated {
                started: Mutex::new(started_tx),
                verdict: Mutex::new(verdict),
            }),
            started,
            say,
        }
    }

    fn lift(&self, d: &Arc<Daemon>, pid: ProjectId, base: &str) -> Asked {
        spawn_lift_probed(d, pid, base, Some(self.probe.clone()))
    }

    /// The commit the next run is on.
    fn next(&self) -> String {
        self.started
            .recv_timeout(std::time::Duration::from_secs(300))
            .expect("a run starts")
    }
}

/// The base branch's commits after a freeze on an earlier one.
struct Moved {
    /// Past the red commit, and no longer the tip.
    past: String,
    tip: String,
}

/// A lint freeze with `fix` as its fix task, and the base branch moved past it on the remote.
/// The local base branch is removed, so that the daemon's own quick look (which
/// reads it) asks for nothing beside the test.
fn frozen_and_moved(s: &Scratch, d: &Arc<Daemon>, fix: Option<u64>) -> Moved {
    sh(&s.repo, &["checkout", "-q", "--detach"]);
    sh(&s.repo, &["branch", "-q", "-D", "main"]);
    let red = tip_of(&s.repo, "origin/main");
    let reason = with_trailer_suites("base red", red.trim(), &[], &["lint".into()]);
    d.store.set_freeze("scratch", &reason, fix, 1000).unwrap();
    let push = |name: &str| {
        s.push_files(&[(name, "1")], "move the base");
        sh(&s.repo, &["fetch", "-q", "origin"]);
        sh(&s.repo, &["rev-parse", "origin/main"])
            .trim()
            .to_string()
    };
    Moved {
        past: push("moved.txt"),
        tip: push("moved.again"),
    }
}

fn idle(d: &Arc<Daemon>, pid: ProjectId) {
    wait_for("the retests to be over", 300, || !retesting(d, pid));
}

#[test]
fn a_request_during_a_retest_runs_after_it_on_the_newest_base() {
    let (s, d, pid) = start();
    let Moved { past, tip } = frozen_and_moved(&s, &d, None);
    let (first, later, latest) = (Gate::new(), Gate::new(), Gate::new());
    assert_eq!(first.lift(&d, pid, &past), Asked::Started);
    assert_eq!(first.next(), past);
    assert_eq!(later.lift(&d, pid, &past), Asked::Queued);
    assert_eq!(latest.lift(&d, pid, &tip), Asked::Queued);
    assert!(later.started.try_recv().is_err() && latest.started.try_recv().is_err());
    first.say.send(Verdict::Red).unwrap();
    // One more run, for the last request, on the tip as it is now.
    assert_eq!(latest.next(), tip);
    latest.say.send(Verdict::Green).unwrap();
    idle(&d, pid);
    assert!(later.started.try_recv().is_err());
    assert!(d.store.freezes().unwrap().is_empty());
}

#[test]
fn a_request_left_behind_a_retest_that_lifts_runs_nothing() {
    let (s, d, pid) = start();
    let Moved { past, .. } = frozen_and_moved(&s, &d, None);
    let (first, later) = (Gate::new(), Gate::new());
    assert_eq!(first.lift(&d, pid, &past), Asked::Started);
    first.next();
    assert_eq!(later.lift(&d, pid, &past), Asked::Queued);
    first.say.send(Verdict::Green).unwrap();
    idle(&d, pid);
    assert!(later.started.try_recv().is_err());
    assert!(d.store.freezes().unwrap().is_empty());
}

#[test]
fn a_retest_that_panics_gives_up_its_turn() {
    let (s, d, pid) = start();
    let Moved { past, tip } = frozen_and_moved(&s, &d, None);
    let (first, later) = (Gate::new(), Gate::new());
    assert_eq!(first.lift(&d, pid, &past), Asked::Started);
    first.next();
    assert_eq!(later.lift(&d, pid, &past), Asked::Queued);
    first.say.send(Verdict::Panic).unwrap();
    // What was queued still runs, and after it a new request starts at once.
    assert_eq!(later.next(), tip);
    later.say.send(Verdict::Panic).unwrap();
    idle(&d, pid);
    assert_eq!(first.lift(&d, pid, &past), Asked::Started);
    first.next();
    first.say.send(Verdict::Green).unwrap();
    idle(&d, pid);
    assert!(d.store.freezes().unwrap().is_empty());
}

#[test]
fn a_gone_fix_task_waits_its_turn_and_keeps_its_one_run() {
    let (s, d, pid) = start();
    // Recorded without the daemon's own reaction to the cancel, which would ask by itself.
    let append = |kind| {
        d.store
            .append(Event {
                at: Timestamp(1),
                kind,
            })
            .unwrap()
    };
    append(EventKind::TaskFiled {
        project: pid,
        title: "Fix it".into(),
        body: String::new(),
        priority: Priority::Urgent,
        trust: TrustSource::Owner,
        explored: false,
        proposed: false,
        blockers: vec![],
        not_before: None,
    });
    let fix = *d.world().unwrap().tasks.keys().next().unwrap();
    append(EventKind::Canceled {
        task: fix,
        delete_branch: false,
    });
    let (first, gone) = (Gate::new(), Gate::new());
    let ask_gone = || spawn_fix_gone(&d, pid, Some(gone.probe.clone()));
    // A lift is running when the fix task is found gone.
    let Moved { past, tip } = frozen_and_moved(&s, &d, None);
    assert_eq!(first.lift(&d, pid, &past), Asked::Started);
    first.next();
    let reason = d.store.freezes().unwrap()[0].reason.clone();
    d.store
        .set_freeze("scratch", &reason, Some(fix.0), 1000)
        .unwrap();
    assert_eq!(ask_gone(), Asked::Queued);
    assert!(gone.started.try_recv().is_err());
    first.say.send(Verdict::Red).unwrap();
    assert_eq!(gone.next(), tip);
    // A run that broke is not the task's one run; one that answered is.
    gone.say.send(Verdict::Panic).unwrap();
    idle(&d, pid);
    assert_eq!(ask_gone(), Asked::Started);
    gone.next();
    gone.say.send(Verdict::Red).unwrap();
    idle(&d, pid);
    assert_eq!(ask_gone(), Asked::Nothing);
    assert_eq!(d.store.freezes().unwrap().len(), 1);
}

/// `integration` in a lift run: it notes the run in `runs`, waits while `gate` exists and `go`
/// does not, and is red. Both files are outside the tree, where `state.dir` says.
fn noting_checks() -> String {
    CHECKS.replacen(
        "echo \"1..1\"\n",
        r#"if [ "$n" = integration ] && [ -f state.dir ]; then
  d="$(cat state.dir)"; echo run >> "$d/runs"
  while [ -f "$d/gate" ] && [ ! -f "$d/go" ]; do sleep 0.05; done
  echo "1..1"; echo "not ok 1 - $n"; exit 1
fi
echo "1..1"
"#,
        1,
    )
}

/// A world with a freeze on `integration` for the `first` batch, its checks noting their runs in
/// `dir`, and the local base branch removed so that only the test asks for a retest.
struct Noted {
    w: W,
    dir: tempfile::TempDir,
    pid: ProjectId,
    /// The commit the freeze is on.
    red: String,
    tip: String,
}

impl Noted {
    fn new() -> Noted {
        let dir = tempfile::tempdir().unwrap();
        let checks = noting_checks();
        let toml = "mode = \"direct\"\nwindow = \"1s\"\nmax_size = 4\nverify = \"after\"\n\
                    [[tier]]\nname = \"batch\"\nsuites = [\"integration\"]\n";
        let w = world_built(
            toml,
            &[
                ("checks.sh", checks.as_str()),
                ("state.dir", dir.path().to_str().unwrap()),
            ],
        );
        let pid = w.d.project_id_by_name("scratch").unwrap();
        let tip = sh(&w.s.repo, &["rev-parse", "origin/main"])
            .trim()
            .to_string();
        sh(&w.s.repo, &["checkout", "-q", "--detach"]);
        sh(&w.s.repo, &["branch", "-q", "-D", "main"]);
        let red = sh(&w.s.repo, &["rev-parse", "origin/main^"])
            .trim()
            .to_string();
        let n = Noted {
            w,
            dir,
            pid,
            red,
            tip,
        };
        n.freeze("first");
        n
    }

    /// Freeze, or renew the freeze, for `batch`.
    fn freeze(&self, batch: &str) {
        let reason = with_trailer_suites(batch, &self.red, &[], &["integration".into()]);
        self.w
            .d
            .store
            .set_freeze("scratch", &reason, None, 1000)
            .unwrap();
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("runs"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

#[test]
fn a_renewed_freeze_is_retested_on_a_base_already_run() {
    let n = Noted::new();
    spawn_lift(&n.w.d, n.pid, &n.tip);
    idle(&n.w.d, n.pid);
    let once = n.runs();
    assert!(once > 0);
    // The same reason on the same base is not run again, by either way of asking.
    spawn_suite_lift(&n.w.d, n.pid, &n.tip);
    assert!(!retesting(&n.w.d, n.pid));
    spawn_lift(&n.w.d, n.pid, &n.tip);
    idle(&n.w.d, n.pid);
    assert_eq!(n.runs(), once);
    n.freeze("second");
    spawn_suite_lift(&n.w.d, n.pid, &n.tip);
    idle(&n.w.d, n.pid);
    assert!(n.runs() > once, "{} runs", n.runs());
}

#[test]
fn a_freeze_renewed_during_a_retest_is_retested_after_it() {
    let n = Noted::new();
    // How often one retest runs the command (a red is run again), on a commit of the same tree.
    let side = sh(
        &n.w.s.repo,
        &[
            "commit-tree",
            "origin/main^{tree}",
            "-p",
            &n.tip,
            "-m",
            "side",
        ],
    );
    spawn_lift(&n.w.d, n.pid, side.trim());
    idle(&n.w.d, n.pid);
    let one = n.runs();
    assert!(one > 0);
    std::fs::write(n.dir.path().join("gate"), "").unwrap();
    spawn_lift(&n.w.d, n.pid, &n.tip);
    wait_for("the run to start", 300, || n.runs() > one);
    let started = n.runs();
    n.freeze("second");
    spawn_suite_lift(&n.w.d, n.pid, &n.tip);
    assert_eq!(n.runs(), started);
    std::fs::write(n.dir.path().join("go"), "").unwrap();
    idle(&n.w.d, n.pid);
    // The run that was going, and one for the renewed freeze.
    assert_eq!(n.runs(), 3 * one);
    // Neither is started over.
    spawn_suite_lift(&n.w.d, n.pid, &n.tip);
    idle(&n.w.d, n.pid);
    assert_eq!(n.runs(), 3 * one);
}

#[test]
fn the_quick_look_runs_nothing_on_a_base_behind_the_red_commit() {
    let mut n = Noted::new();
    let stale = std::mem::replace(&mut n.red, n.tip.clone());
    n.freeze("second");
    spawn_suite_lift(&n.w.d, n.pid, &stale);
    assert!(!retesting(&n.w.d, n.pid));
    spawn_lift(&n.w.d, n.pid, &stale);
    idle(&n.w.d, n.pid);
    assert_eq!(n.runs(), 0);
    assert_eq!(n.w.d.store.freezes().unwrap().len(), 1);
}
