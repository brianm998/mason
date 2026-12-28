// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: git on a bare remote.

//! #3739: a queued GitHub run is cancelled for a node only once the node's unit is held, and the
//! moves of a run are counted in a file, not in the daemon's memory. GitHub is a fake that leaves
//! the run queued; the clock is driven, and nothing asserts a duration. What is not run: the
//! suite's command on the node, or a real runner.

use crate::gha_hop::{hold, node_full, status, suite, world, NID, ON};
use crate::support::wait_for;
use mason_adapter_api::http::{Http, Request, Response, Transport};
use mason_adapters::github::{GitHub, TokenRef};
use mason_core::TaskId;
use mason_daemon::batch_suite;
use mason_daemon::nodes::{self, Os};
use mason_daemon::place::{Place, Source};
use mason_daemon::remote::{
    moves_of, run_or_fallback, units_for, Clock, Grant, NodeMove, Outcome, Reserved, RunSpec, Site,
    StopWhy,
};
use mason_daemon::sched::Lease;
use mason_scheduler::{Needs, Rank};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The fake clock, and how long each sleep really takes (so that another thread can act).
struct Fake(AtomicU64, Duration);
impl Clock for Fake {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    fn sleep(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
        std::thread::sleep(self.1);
    }
}

/// A GitHub whose run stays queued, until `started` says a runner has taken its job.
#[derive(Default)]
struct Queued {
    branch: Mutex<Option<String>>,
    cancels: AtomicUsize,
    started: Arc<AtomicBool>,
}

fn answer(status: u16, body: serde_json::Value) -> Result<Response, Transport> {
    Ok(Response {
        status,
        headers: vec![],
        body: body.to_string(),
    })
}

impl Http for Queued {
    fn send(&self, r: &Request) -> Result<Response, Transport> {
        let u = r.url.as_str();
        if r.method == "POST" && u.ends_with("/cancel") {
            self.cancels.fetch_add(1, Ordering::SeqCst);
            return answer(202, serde_json::json!({}));
        }
        if r.method == "POST" && u.ends_with("/dispatches") {
            let body: serde_json::Value =
                serde_json::from_str(r.body.as_deref().unwrap_or("{}")).unwrap_or_default();
            *self.branch.lock().unwrap() = body["ref"].as_str().map(str::to_string);
            return answer(204, serde_json::json!({}));
        }
        if u.contains("/actions/caches?ref=") {
            return answer(
                200,
                serde_json::json!({"total_count": 0, "actions_caches": []}),
            );
        }
        let run = serde_json::json!({
            "id": 4242, "status": "queued", "conclusion": null,
            "head_branch": *self.branch.lock().unwrap(), "event": "workflow_dispatch",
            "html_url": "https://github.com/o/r/actions/runs/4242",
            "created_at": ""
        });
        if u.contains("/actions/runs?head_sha=") {
            return answer(200, serde_json::json!({"workflow_runs": [run]}));
        }
        if u.ends_with("/actions/runs/4242") {
            return answer(200, run);
        }
        if u.contains("/actions/runs/4242/jobs") {
            let job = if self.started.load(Ordering::SeqCst) {
                "in_progress"
            } else {
                "queued"
            };
            return answer(
                200,
                serde_json::json!({"jobs": [{"id": 9000, "name": "run", "status": job,
                    "started_at": null, "completed_at": null}]}),
            );
        }
        Err(Transport(format!("no answer for {} {u}", r.method)))
    }
}

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {o:?}");
}

/// A worktree whose `origin` is a local bare repository that has the run workflow on `main`.
fn repo(root: &Path) -> std::path::PathBuf {
    let (wt, bare) = (root.join("wt"), root.join("origin.git"));
    std::fs::create_dir_all(wt.join(".github/workflows")).unwrap();
    let bare = bare.to_str().unwrap();
    git(root, &["init", "-q", "--bare", "-b", "main", bare]);
    git(&wt, &["init", "-q", "-b", "main"]);
    std::fs::write(
        wt.join(".github/workflows/mason-run.yml"),
        "name: run\non:\n  workflow_dispatch:\njobs: {}\n",
    )
    .unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-qm", "base"]);
    git(&wt, &["remote", "add", "origin", bare]);
    git(&wt, &["push", "-q", "origin", "main"]);
    git(&wt, &["fetch", "-q", "origin"]);
    wt
}

/// Follows one queued run for twenty minutes of the fake clock, then leaves it where it is.
/// Returns whether it was handed back for a node, and how often it was cancelled.
fn follow(id: &str, mv: &NodeMove, gh: Arc<Queued>) -> (bool, usize) {
    follow_until(id, mv, gh, None)
}

/// [`follow`], or until `done` is set: the clock then runs on for as long as the test acts.
fn follow_until(
    id: &str,
    mv: &NodeMove,
    gh: Arc<Queued>,
    done: Option<Arc<AtomicBool>>,
) -> (bool, usize) {
    let root = tempfile::tempdir().unwrap();
    let token = root.path().join("token");
    std::fs::write(&token, "x").unwrap();
    let pause = Duration::from_millis(if done.is_some() { 5 } else { 0 });
    let clock = Arc::new(Fake(AtomicU64::new(1_000_000), pause));
    let site = Site {
        cwd: repo(root.path()),
        remote: "origin".into(),
        base_ref: "origin/main".into(),
        workflow: "mason-run.yml".into(),
        branch_workflows: Default::default(),
        pickup_timeout: Duration::from_secs(36_000),
        fallback_local: false,
        spill_after: None,
        local_room: None,
        node_move: Some(mv.clone()),
        local_barred: None,
        no_place_wait: None,
        resplit: None,
        test_env: vec![],
        host_os: Os::Linux,
        default_label_free: false,
        gh: GitHub::new(
            gh.clone(),
            "https://api.github.com",
            "o/r",
            TokenRef::File(token),
        ),
        clock: clock.clone(),
        poll_s: 10,
        env_retry: Duration::from_secs(30),
        on_phase: None,
        on_wait: None,
        grant_wait: None,
        on_poll: None,
        owner_tag: String::new(),
    };
    let spec = RunSpec {
        id: id.into(),
        project: "scratch".into(),
        suite: "cargo-workspace".into(),
        build: None,
        command: "cargo test".into(),
        rerun: None,
        results_file: None,
        // Longer than the run is followed: a runner that takes the job is not cut off.
        limit: Duration::from_secs(36_000),
        env: vec![],
        runs_on: "ubuntu-latest".into(),
        tree_key: "tree".into(),
        shards: 1,
        only: vec![],
        shard_lists: vec![],
        shard_command: None,
        partial_lists: false,
        keep_delivered: false,
        shards_wanted: 1,
        width: 0,
        first: vec![],
        skip: vec![],
        leave: vec![],
    };
    let grant = Grant::borrowed(None, units_for("ubuntu-latest", 8));
    let end = clock.now_ms() + 20 * 60_000;
    // A guard against a hang, should what the test waits for never happen.
    let began = std::time::Instant::now();
    let stop = move || {
        let over = match &done {
            Some(done) => done.load(Ordering::SeqCst) || began.elapsed().as_secs() > 90,
            None => clock.now_ms() > end,
        };
        over.then_some(StopWhy::Detached)
    };
    let out = run_or_fallback(&site, &spec, &root.path().join("logs"), &stop, &grant);
    let handed_back = match out {
        Ok(None) => true,
        Ok(Some(Outcome::Stopped(StopWhy::Detached))) => false,
        other => panic!("the run ended in another way: {other:?}"),
    };
    (handed_back, gh.cancels.load(Ordering::SeqCst))
}

fn one_slot(d: &Arc<mason_daemon::Daemon>) {
    d.nodes.seed(NID, "marmot", status(0, false));
    d.broker.set_pool_units(&nodes::resource(NID), 1);
}

fn queued(d: &Arc<mason_daemon::Daemon>, task: u64) -> NodeMove {
    nodes::queued_move(d, "scratch", Some(task), Some(&suite(None))).expect("a move is set")
}

#[test]
fn two_queued_runs_and_one_free_slot_move_only_one() {
    let (_s, d) = world(ON);
    one_slot(&d);
    let (first, second) = (queued(&d, 1), queued(&d, 2));
    assert_eq!(follow("a", &first, Arc::default()), (true, 1));
    let unit: Reserved = first.take().expect("the unit goes to the caller");
    assert_eq!(unit.nid, NID);
    assert_eq!(d.broker.used(&nodes::resource(NID)), 1);
    assert_eq!(follow("b", &second, Arc::default()), (false, 0));
    assert!(second.take().is_none());
}

#[test]
fn a_run_that_gets_no_unit_keeps_its_github_run() {
    let (_s, d) = world(ON);
    one_slot(&d);
    let mut mv = queued(&d, 1);
    let asked = Arc::new(AtomicUsize::new(0));
    let a = asked.clone();
    // A node looks free and its unit is taken by someone else first.
    mv.reserve = Arc::new(move || {
        a.fetch_add(1, Ordering::SeqCst);
        None
    });
    assert_eq!(follow("a", &mv, Arc::default()), (false, 0));
    assert!(asked.load(Ordering::SeqCst) > 0, "asked after the bound");
    assert_eq!(moves_of(&mv, "tree"), 0);
}

#[test]
fn a_unit_is_released_when_the_run_has_started() {
    let (_s, d) = world(ON);
    one_slot(&d);
    let mut mv = queued(&d, 1);
    let gh: Arc<Queued> = Arc::default();
    let (started, take) = (gh.started.clone(), mv.reserve.clone());
    let taken = Arc::new(AtomicUsize::new(0));
    let t = taken.clone();
    // A runner takes the job between the last look at the jobs and the unit being held.
    mv.reserve = Arc::new(move || {
        let unit = take();
        if unit.is_some() {
            t.fetch_add(1, Ordering::SeqCst);
            started.store(true, Ordering::SeqCst);
        }
        unit
    });
    assert_eq!(follow("a", &mv, gh), (false, 0));
    assert_eq!(taken.load(Ordering::SeqCst), 1);
    assert_eq!(d.broker.used(&nodes::resource(NID)), 0);
    assert!(mv.take().is_none());
    assert_eq!(moves_of(&mv, "tree"), 0);
}

#[test]
fn the_move_count_survives_a_restart() {
    let (_s, d) = world(ON);
    one_slot(&d);
    for n in 1..=2 {
        // A new move each time, as a restarted daemon makes it: only the record is shared.
        let mv = queued(&d, 1);
        assert_eq!(follow("a", &mv, Arc::default()), (true, 1));
        assert_eq!(moves_of(&queued(&d, 1), "tree"), n);
        drop(mv.take());
    }
    let third = queued(&d, 1);
    assert_eq!(follow("a", &third, Arc::default()), (false, 0));
    assert_eq!(d.broker.used(&nodes::resource(NID)), 0);
}

/// Every request waiting for the node's unit.
fn in_line(d: &Arc<mason_daemon::Daemon>) -> u32 {
    let last = Rank::new(false, 0, 9, u64::MAX, u64::MAX, false).debt();
    d.broker.waiting_ahead_of(&nodes::resource(NID), last)
}

/// An urgent, old task's request for the node's unit, waiting in its line.
fn task_waits(d: &Arc<mason_daemon::Daemon>) -> std::sync::mpsc::Receiver<Lease> {
    let (tx, rx) = std::sync::mpsc::channel();
    let line = d.clone();
    std::thread::spawn(move || {
        let lease = line.broker.acquire_beside(
            TaskId(5),
            "#5 test",
            Rank::new(false, 1, 0, 1, 5, false),
            Needs::of(&[(&nodes::resource(NID), 1)]),
            &|| true,
            &mut |_| {},
        );
        let _ = tx.send(lease.unwrap());
    });
    wait_for("the task's request in the node's line", 60, || {
        in_line(d) == 1
    });
    rx
}

fn of_a_batch(d: &Arc<mason_daemon::Daemon>) -> NodeMove {
    nodes::queued_move(d, "scratch", None, Some(&suite(None))).expect("a move is set")
}

const LANDING_RUN: &str = "b7-u-cargo-workspace";

#[test]
fn a_queued_landing_run_takes_the_next_node_slot_ahead_of_waiting_task_work() {
    let (_s, d) = world(ON);
    let other = node_full(&d);
    let task = task_waits(&d);
    let on_github = Place::GitHub {
        runs_on: "ubuntu-latest".into(),
        from: Source::Global,
        why: String::new(),
    };
    batch_suite::placed(&d, "scratch", "b7-u", "cargo-workspace", &on_github);
    let mv = of_a_batch(&d);
    let run = {
        let mv = mv.clone();
        std::thread::spawn(move || {
            follow_until(LANDING_RUN, &mv, Arc::default(), Some(Default::default()))
        })
    };
    wait_for("the batch's request in the node's line", 60, || {
        in_line(&d) == 2
    });
    drop(other);
    assert_eq!(run.join().unwrap(), (true, 1));
    let unit = mv.take().expect("the unit goes to the caller");
    assert_eq!(unit.nid, NID);
    assert!(task.try_recv().is_err(), "the task still waits");
    let placed = batch_suite::read(&d.store, 7)[0].placed.clone();
    assert!(placed.contains("also waiting for node marmot"), "{placed}");
}

#[test]
fn a_landing_run_a_runner_started_gives_up_its_place_in_the_node_line() {
    let (_s, d) = world(ON);
    let other = node_full(&d);
    let mv = of_a_batch(&d);
    let gh: Arc<Queued> = Arc::default();
    let done: Arc<AtomicBool> = Default::default();
    let run = {
        let (mv, gh, done) = (mv.clone(), gh.clone(), done.clone());
        std::thread::spawn(move || follow_until(LANDING_RUN, &mv, gh, Some(done)))
    };
    wait_for("the batch's request in the node's line", 60, || {
        in_line(&d) == 1
    });
    gh.started.store(true, Ordering::SeqCst);
    wait_for("the request out of the line", 60, || in_line(&d) == 0);
    drop(other);
    // The freed unit is for others: nothing of the run holds it.
    drop(hold(&d, &nodes::resource(NID), 6));
    assert_eq!(d.broker.used(&nodes::resource(NID)), 0);
    done.store(true, Ordering::SeqCst);
    assert_eq!(run.join().unwrap(), (false, 0));
    assert!(mv.take().is_none());
}

#[test]
fn an_outside_recheck_keeps_its_rank_behind_task_work() {
    let (_s, d) = world(ON);
    let other = node_full(&d);
    let task = task_waits(&d);
    let mv = of_a_batch(&d);
    let ask = mv
        .landing
        .clone()
        .expect("a run of no task may be a batch's");
    for id in [
        "outside-a8ee9b3926-u-cargo-workspace",
        "b7-post-n-cargo-workspace",
        "b7-post-exit-n-cargo-workspace",
        "debt3-n-cargo-workspace",
    ] {
        assert!(ask(id).is_none(), "{id} is no landing run");
    }
    assert!(ask(LANDING_RUN).is_some());
    drop(other);
    let lease = task.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(
        follow("outside-a8ee9b3926-u-cargo-workspace", &mv, Arc::default()),
        (false, 0)
    );
    assert!(mv.take().is_none());
    drop(lease);
}
