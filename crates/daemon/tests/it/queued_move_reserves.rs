// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(unix)]
// Unix-only: git on a bare remote.

//! #3739: a queued GitHub run is cancelled for a node only once the node's unit is held, and the
//! moves of a run are counted in a file, not in the daemon's memory. GitHub is a fake that leaves
//! the run queued; the clock is driven, and nothing asserts a duration. What is not run: the
//! suite's command on the node, or a real runner.

use crate::gha_hop::{status, suite, world, NID, ON};
use mason_adapter_api::http::{Http, Request, Response, Transport};
use mason_adapters::github::{GitHub, TokenRef};
use mason_daemon::nodes::{self, Os};
use mason_daemon::remote::{
    moves_of, run_or_fallback, units_for, Clock, Grant, NodeMove, Outcome, Reserved, RunSpec, Site,
    StopWhy,
};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Fake(AtomicU64);
impl Clock for Fake {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    fn sleep(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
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
            return answer(200, serde_json::json!({"total_count": 0, "actions_caches": []}));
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
    let root = tempfile::tempdir().unwrap();
    let token = root.path().join("token");
    std::fs::write(&token, "x").unwrap();
    let clock = Arc::new(Fake(AtomicU64::new(1_000_000)));
    let site = Site {
        cwd: repo(root.path()),
        remote: "origin".into(),
        base_ref: "origin/main".into(),
        workflow: "mason-run.yml".into(),
        branch_workflows: false,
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
    };
    let grant = Grant::borrowed(None, units_for("ubuntu-latest", 8));
    let end = clock.now_ms() + 20 * 60_000;
    let stop = move || (clock.now_ms() > end).then_some(StopWhy::Detached);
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
