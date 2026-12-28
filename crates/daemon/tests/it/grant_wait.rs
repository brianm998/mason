// SPDX-License-Identifier: GPL-3.0-or-later

//! A run that asks GitHub for runner units again (#3015): the wait is a recorded capacity wait,
//! and it ends at its bound. The clock and the broker are driven; nothing asserts a duration.

use mason_adapter_api::http::{Http, Request, Response, Transport};
use mason_adapters::github::{GitHub, TokenRef};
use mason_core::TaskId;
use mason_daemon::cpu::FakeCpu;
use mason_daemon::nodes::Os;
use mason_daemon::remote::{
    wait_for_grant, Clock, Grant, NodeMove, Reserved, RunSpec, Site, StopWhy, Waited,
    MOVED_TO_NODE, NO_RESULT_INFRA,
};
use mason_daemon::sched::{Broker, Lease, ResourceCfg};
use mason_scheduler::{Needs, Rank};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct NoHttp;
impl Http for NoHttp {
    fn send(&self, _r: &Request) -> Result<Response, Transport> {
        Err(Transport("no network in this test".into()))
    }
}

struct Fake(AtomicU64);
impl Clock for Fake {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    fn sleep(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

fn spec() -> RunSpec {
    RunSpec {
        id: "t".into(),
        project: "p".into(),
        suite: "cargo-workspace".into(),
        build: None,
        command: "cargo test".into(),
        rerun: None,
        results_file: None,
        limit: Duration::from_secs(600),
        env: vec![],
        runs_on: "ubuntu-latest".into(),
        tree_key: String::new(),
        shards: 8,
        only: vec![],
        shard_lists: vec![],
        shard_command: None,
        partial_lists: false,
        keep_delivered: false,
        shards_wanted: 8,
        width: 0,
        first: vec![],
        skip: vec![],
        leave: vec![],
    }
}

/// A move that takes the one unit of a node that has room.
fn node_move() -> NodeMove {
    let dir = tempfile::tempdir().unwrap().keep();
    let cfg = ResourceCfg {
        pools: BTreeMap::from([("node:n1".to_string(), 1)]),
        ..Default::default()
    };
    let b = Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        2,
        FakeCpu::new(0),
        &[],
    )
    .unwrap();
    NodeMove::new(
        "grant-wait-test".into(),
        Duration::from_secs(1),
        dir.join("moves"),
        Arc::new(move || {
            Some(Reserved {
                nid: "n1".into(),
                name: "marmot".into(),
                lease: b
                    .acquire(
                        TaskId(1),
                        "move",
                        Rank::new(false, 3, 0, 1, 1, false),
                        Needs::of(&[("node:n1", 1)]),
                        &|| true,
                        &mut |_| {},
                    )
                    .unwrap(),
                on_move: None,
            })
        }),
    )
}

type Log = Arc<Mutex<Vec<Option<String>>>>;

fn site(clock: Arc<Fake>, log: &Log, node_room: bool) -> Site {
    let l = log.clone();
    Site {
        cwd: std::env::temp_dir(),
        remote: "origin".into(),
        base_ref: "origin/main".into(),
        workflow: "mason-run.yml".into(),
        branch_workflows: Default::default(),
        pickup_timeout: Duration::from_secs(1200),
        fallback_local: false,
        spill_after: None,
        local_room: None,
        node_move: node_room.then(node_move),
        local_barred: None,
        no_place_wait: None,
        resplit: Some(Arc::new(|s, n| RunSpec { shards: n, ..s })),
        test_env: vec![],
        host_os: Os::Linux,
        default_label_free: false,
        gh: GitHub::new(
            Arc::new(NoHttp),
            "https://api.github.com",
            "o/r",
            TokenRef::Env("MASON_GRANT_WAIT_TOKEN".into()),
        ),
        clock,
        poll_s: 10,
        env_retry: Duration::from_secs(30),
        on_phase: None,
        on_wait: Some(Arc::new(move |t: Option<&str>| {
            l.lock().unwrap().push(t.map(str::to_string));
        })),
        grant_wait: Some(Duration::from_secs(60)),
        on_poll: None,
        owner_tag: String::new(),
    }
}

fn lease(b: &Arc<Broker>, task: u64, n: u32) -> Lease {
    b.acquire(
        TaskId(task),
        &format!("#{task} test step"),
        Rank::new(false, 3, 0, task, task, false),
        Needs::of(&[("gha", n)]),
        &|| true,
        &mut |_| {},
    )
    .unwrap()
}

/// A pool of 4 runner units with another task holding 3 and this run's grant holding 1: the run
/// wants 4 and has to wait.
fn pool(dir: &std::path::Path) -> (Arc<Broker>, Lease, Grant) {
    let cfg = ResourceCfg {
        machine: BTreeMap::from([("compile".to_string(), 3)]),
        pools: BTreeMap::from([("gha".to_string(), 4)]),
        ..Default::default()
    };
    let b = Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        2,
        FakeCpu::new(0),
        &[],
    )
    .unwrap();
    let other = lease(&b, 9, 3);
    let grant = Grant::of(lease(&b, 1, 1));
    (b, other, grant)
}

fn until(what: &str, f: impl Fn() -> bool) {
    // A generous number of looks, not a time: the wait ends as soon as the condition holds.
    for _ in 0..12_000 {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what}");
}

fn run_wait(site: Site, grant: Grant) -> std::thread::JoinHandle<Waited> {
    std::thread::spawn(move || {
        wait_for_grant(
            &site,
            &spec(),
            4,
            "granted 1 of 8",
            &|| None::<StopWhy>,
            &grant,
        )
    })
}

#[test]
fn a_regrant_wait_is_recorded_as_a_capacity_wait_for_the_task() {
    let dir = tempfile::tempdir().unwrap();
    let (_b, other, grant) = pool(dir.path());
    let log: Log = Arc::default();
    let h = run_wait(site(Arc::new(Fake(AtomicU64::new(1))), &log, false), grant);
    until("the wait was never recorded", || {
        log.lock().unwrap().iter().any(|e| e.is_some())
    });
    drop(other);
    let w = h.join().unwrap();
    assert!(matches!(&w, Waited::Ready(..)), "the grant came");
    let log = log.lock().unwrap();
    assert!(log
        .first()
        .unwrap()
        .as_deref()
        .is_some_and(|t| !t.is_empty()));
    assert_eq!(log.last().unwrap(), &None, "the wait was ended");
}

#[test]
fn a_regrant_wait_past_its_bound_moves_to_a_node_that_can_run_the_suite() {
    let dir = tempfile::tempdir().unwrap();
    let (_b, _other, grant) = pool(dir.path());
    let log: Log = Arc::default();
    let clock = Arc::new(Fake(AtomicU64::new(1)));
    let h = run_wait(site(clock.clone(), &log, true), grant);
    until("the wait was never recorded", || {
        log.lock().unwrap().iter().any(|e| e.is_some())
    });
    clock.0.fetch_add(61_000, Ordering::SeqCst);
    let w = h.join().unwrap();
    match &w {
        Waited::Over(why) => assert!(why.starts_with(MOVED_TO_NODE), "{why}"),
        _ => panic!("the wait did not end at its bound"),
    }
}

#[test]
fn a_regrant_wait_past_its_bound_with_no_node_ends_as_no_result_and_spends_no_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let (_b, _other, grant) = pool(dir.path());
    let log: Log = Arc::default();
    let clock = Arc::new(Fake(AtomicU64::new(1)));
    let h = run_wait(site(clock.clone(), &log, false), grant);
    until("the wait was never recorded", || {
        log.lock().unwrap().iter().any(|e| e.is_some())
    });
    clock.0.fetch_add(61_000, Ordering::SeqCst);
    let w = h.join().unwrap();
    match &w {
        // "no result (infrastructure)" is the end #1222 charges no attempt for.
        Waited::Over(why) => assert!(why.starts_with(NO_RESULT_INFRA), "{why}"),
        _ => panic!("the wait did not end at its bound"),
    }
    assert_eq!(log.lock().unwrap().last().unwrap(), &None);
}
