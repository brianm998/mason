// SPDX-License-Identifier: GPL-3.0-or-later

//! #3887: a check a node refuses gives the node's unit back before it waits for GitHub, and
//! keeps its place in the GitHub line. The node is a fake that answers every start of a job with
//! 409, and every GitHub runner unit is taken by another request. Nothing here asserts a
//! duration. What is not run: a real node, and a GitHub run (the check is stopped, or GitHub
//! never answers, once it has its runner unit).

use crate::gha_hop::{hold, suite, world, NID, ON};
use crate::node_full_is_a_wait::{serve_node, Seen};
use crate::support::*;
use axum::http::StatusCode;
use mason_core::TaskId;
use mason_daemon::hostedcheck::{run, CheckSpec};
use mason_daemon::nodes;
use mason_daemon::remote::Grant;
use mason_daemon::sched::Lease;
use mason_daemon::Daemon;
use mason_scheduler::{Needs, Rank};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

struct Refused {
    s: Scratch,
    d: Arc<Daemon>,
    res: String,
    /// Another project's run, holding the only GitHub unit.
    gha: Option<Lease>,
    seen: Arc<Seen>,
    stop: Arc<AtomicBool>,
    _rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

impl Refused {
    fn new() -> Refused {
        std::env::set_var("MASON_NODE_POLL_MS", "10");
        let (s, d) = world(ON);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (seen, dir) = serve_node(&d, &rt, NID, |_| StatusCode::CONFLICT);
        let res = nodes::resource(NID);
        d.broker.set_pool_units(&res, 1);
        let gha = Some(hold(&d, "gha", 901));
        Refused {
            s,
            d,
            res,
            gha,
            seen,
            stop: Arc::new(AtomicBool::new(false)),
            _rt: rt,
            _dir: dir,
        }
    }

    /// Run task 7's check under the node unit its request was granted, on a thread.
    fn check(&self) -> std::thread::JoinHandle<()> {
        let grant = Grant::of(hold(&self.d, &self.res, 7));
        let stop = self.stop.clone();
        let spec = CheckSpec {
            id_prefix: "t7r1-check".into(),
            log_dir: self.s.root.path().join("logs"),
            cmd: "true".into(),
            build: None,
            cwd: self.s.repo.clone(),
            env: vec![],
            limit: Duration::from_secs(600),
            tree: "tree-a".into(),
            stop: Some(Arc::new(move || {
                stop.load(Ordering::SeqCst).then(|| "enough".to_string())
            })),
            holds: Default::default(),
            label: "#7 check".into(),
            place: Some((Some(TaskId(7)), Box::new((*suite(None)).clone()))),
            global: false,
            reuse_delivered: false,
        };
        let d = self.d.clone();
        std::thread::spawn(move || {
            let _ = run(&d, &spec, &grant);
        })
    }
}

#[test]
fn a_check_the_node_refused_gives_its_unit_back_before_it_waits_for_github() {
    let r = Refused::new();
    let check = r.check();
    wait_for("the check waiting for a GitHub unit", 60, || {
        r.seen.asked.load(Ordering::SeqCst) > 0 && r.d.broker.waiting_for("gha") == 1
    });
    assert_eq!(r.d.broker.used(&r.res), 0, "the node's unit went back");
    let other = hold(&r.d, &r.res, 8);
    assert_eq!(r.d.broker.waiting_for("gha"), 1, "the check still waits");
    drop(other);
    r.stop.store(true, Ordering::SeqCst);
    check.join().unwrap();
}

#[test]
fn a_check_the_node_refused_keeps_its_place_in_the_github_line() {
    let mut r = Refused::new();
    // A request that ranks behind the check's waits for the unit before the check asks for it.
    let (tx, rx) = mpsc::channel();
    let d = r.d.clone();
    std::thread::spawn(move || {
        let lease = d.broker.acquire(
            TaskId(8),
            "#8",
            Rank::new(false, 3, 2, 8, 8, false),
            Needs::of(&[("gha", 1)]),
            &|| true,
            &mut |_| {},
        );
        let _ = tx.send(lease);
    });
    wait_for("the other request in line", 60, || {
        r.d.broker.waiting_for("gha") == 1
    });
    let _check = r.check();
    wait_for("the check in line too", 60, || {
        r.d.broker.waiting_for("gha") == 2
    });
    drop(r.gha.take());
    wait_for("the unit granted", 60, || {
        r.d.broker.waiting_for("gha") == 1
    });
    assert!(rx.try_recv().is_err(), "the check was ahead of it");
    assert_eq!(r.d.broker.used("gha"), 1);
    r.stop.store(true, Ordering::SeqCst);
}
