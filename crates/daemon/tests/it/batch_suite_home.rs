// SPDX-License-Identifier: GPL-3.0-or-later

//! #3876: a landing batch's suite runs and reruns go to the host that built the batch or showed
//! the red.
//!
//! The nodes are fakes on this machine that speak the real TLS, keep the body of each start of a
//! job and refuse it, so the run then goes on as any refused run does. The clock is given to
//! `batch_suite_place_at`. Nothing here asserts a duration. What is not run: a suite's command on
//! a real node or GitHub runner.

use crate::support::*;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::any;
use axum::{Json, Router};
use mason_daemon::batch_home;
use mason_daemon::batch_suite::{self, RedHost, RedKind};
use mason_daemon::place::{batch_suite_place_at, BatchSuite, Place};
use mason_daemon::suites::{self, BatchCover};
use mason_daemon::{lan, node_serve, Daemon};
use mason_definition::Definition;
use mason_testing::{ParserKind, Suite};
use serde_json::json;
use std::sync::{Arc, Mutex};

const B: u64 = 1825;
const ROUND: &str = "b1825-r1xn";

/// The starts of a job the fake nodes were asked for, in order: the node's name and the body.
pub type Starts = Arc<Mutex<Vec<(String, String)>>>;

async fn fake_node(
    State((name, starts)): State<(String, Starts)>,
    req: Request,
) -> axum::response::Response {
    let start = req.method() == "POST" && req.uri().path() == "/node/jobs";
    let body = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    if !start {
        return (StatusCode::OK, Json(json!({"has": []}))).into_response();
    }
    starts
        .lock()
        .unwrap()
        .push((name, String::from_utf8_lossy(&body).into_owned()));
    let why = json!({"error": "the fake node takes no job"});
    (StatusCode::INTERNAL_SERVER_ERROR, Json(why)).into_response()
}

/// Serve a fake node called `name`, seeded in `d` as paired with a slot free. It lives as long as
/// `rt` and the returned directory.
pub fn serve_node(
    d: &Arc<Daemon>,
    rt: &tokio::runtime::Runtime,
    nid: &str,
    name: &str,
    starts: &Starts,
) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let identity = lan::load_or_create_identity(dir.path()).unwrap();
    let fp = lan::sha256_hex(&identity.0);
    let acceptor =
        tokio_rustls::TlsAcceptor::from(node_serve::server_config(identity.0, identity.1).unwrap());
    let app = Router::new()
        .fallback(any(fake_node))
        .with_state((name.to_string(), starts.clone()));
    let port = rt.block_on(async {
        let l = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(node_serve::serve(l, acceptor, app));
        port
    });
    d.nodes.seed_at(
        nid,
        name,
        port,
        &fp,
        json!({
            "accepting": true,
            "jobs": {"max": 3, "running": 0},
            "toolchains": {"rust": ["1.96.0"], "xcode": []},
            "needs": {},
        }),
    );
    d.broker
        .set_pool_units(&mason_daemon::nodes::resource(nid), 3);
    dir
}

struct World {
    s: Scratch,
    d: Arc<Daemon>,
    rt: tokio::runtime::Runtime,
    dirs: Vec<tempfile::TempDir>,
    starts: Starts,
}

impl World {
    fn new() -> World {
        std::env::set_var("MASON_NODE_POLL_MS", "10");
        let s = Scratch::new("true", happy_script());
        std::fs::write(
            s.config_dir.join("daemon.toml"),
            "[nodes]\nenabled = true\n",
        )
        .unwrap();
        let d = s.start();
        World {
            s,
            d,
            rt: tokio::runtime::Runtime::new().unwrap(),
            dirs: vec![],
            starts: Starts::default(),
        }
    }

    /// Serve a fake node called `name`, seeded as paired with a slot free.
    fn node(&mut self, nid: &str, name: &str) {
        let dir = serve_node(&self.d, &self.rt, nid, name, &self.starts);
        self.dirs.push(dir);
    }

    /// The node the run went to first, and the body of that start. A refused start may be
    /// tried again elsewhere, which is not what is tested here.
    fn first_start(&self) -> (String, String) {
        let starts = self.starts.lock().unwrap();
        starts.first().cloned().expect("a node was sent the job")
    }

    /// The batch's first build ran on `name`'s slot 6.
    fn built_on(&self, nid: &str, name: &str) {
        batch_home::record_slot(&self.d.cfg.data_dir, "scratch", B, nid, name, 6, now());
    }

    fn place(&self, suite: &Suite, red: Option<&RedHost>) -> BatchSuite {
        batch_suite_place_at(&self.d, "scratch", B, suite, red, &mut None, now())
    }

    /// Run the failing test of the batch alone, as landing does after a red.
    fn rerun(&self) {
        let pid = self.d.project_id_by_name("scratch").unwrap();
        let project = self.d.project(pid).unwrap().clone();
        let mut def = Definition::empty();
        def.testing.suites.push(cargo());
        let failing = [("cargo".to_string(), vec!["flaky".to_string()])].into();
        suites::run_alone(
            &self.d,
            &project,
            &def,
            &failing,
            &self.s.repo,
            &self.s.root.path().join("logs"),
            ROUND,
            None,
            false,
            false,
            &BatchCover::default(),
        );
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A suite whose rerun passes the test `flaky`.
fn cargo() -> Suite {
    let mut s = Suite::new("cargo", "true", ParserKind::Tap);
    s.rerun = Some("printf 'ok 1 - flaky\\n1..1\\n' # {tests}".into());
    s
}

fn red_on(kind: RedKind, name: &str, os: &str) -> RedHost {
    RedHost {
        kind,
        name: name.into(),
        os: os.into(),
    }
}

fn went_to(p: &BatchSuite) -> &str {
    match p {
        BatchSuite::Go(Place::Node { name, .. }) => name,
        other => panic!("not sent to a node: {other:?}"),
    }
}

#[test]
fn a_batch_suite_goes_to_the_batch_home_node_with_its_slot_key() {
    let mut w = World::new();
    // `marmot` would win by name.
    w.node("n1", "marmot");
    w.node("n2", "zeta");
    w.built_on("n2", "zeta");
    assert_eq!(went_to(&w.place(&cargo(), None)), "zeta");
    w.rerun();
    let (node, job) = w.first_start();
    assert_eq!(node, "zeta");
    assert!(
        job.contains("MASON_SLOT_KEY") && job.contains(&batch_home::slot_key(B)),
        "{job}"
    );
}

#[test]
fn a_rerun_goes_to_the_host_that_showed_the_red() {
    let mut w = World::new();
    w.node("n1", "marmot");
    w.node("n2", "zeta");
    w.built_on("n2", "zeta");
    let red = red_on(RedKind::Node, "marmot", "macOS");
    batch_suite::set_red_host(&w.d.store, B, "cargo", &red);
    w.rerun();
    let (node, job) = w.first_start();
    assert_eq!(node, "marmot");
    assert!(job.contains(&batch_home::slot_key(B)), "{job}");
    // A red GitHub showed goes back to GitHub.
    let mut on_github = cargo();
    on_github.runs_on = Some("ubuntu-latest".into());
    let p = w.place(
        &on_github,
        Some(&red_on(RedKind::Github, "GitHub", "Linux")),
    );
    assert!(
        matches!(&p, BatchSuite::Go(Place::GitHub { runs_on, .. }) if runs_on == "ubuntu-latest"),
        "{p:?}"
    );
}

#[test]
fn a_rerun_leaves_a_lost_home_and_the_step_says_why() {
    let mut w = World::new();
    w.node("n1", "marmot");
    w.built_on("n9", "gone");
    let red = red_on(RedKind::Node, "gone", "macOS");
    batch_suite::set_red_host(&w.d.store, B, "cargo", &red);
    w.rerun();
    let rows = batch_suite::read(&w.d.store, B);
    let row = rows.iter().find(|r| r.suite == "cargo").expect("a row");
    assert!(
        row.placed.contains("rerun left its host") && row.placed.contains("gone is unusable"),
        "{}",
        row.placed
    );
}

#[test]
fn a_suite_the_home_cannot_run_is_placed_as_before() {
    let mut w = World::new();
    w.node("n1", "marmot");
    w.built_on("n1", "marmot");
    let as_now = BatchSuite::AsNow { why: None };
    let mut windows = cargo();
    windows.runs_on = Some("windows-latest".into());
    assert_eq!(w.place(&windows, None), as_now);
    let mut stays = cargo();
    stays.remote = false;
    assert_eq!(w.place(&stays, None), as_now);
    // The home is still the batch's.
    let home = batch_home::get(&w.d.cfg.data_dir, "scratch", B).unwrap();
    assert_eq!((home.name.as_str(), home.slot), ("marmot", Some(6)));
    assert!(home.left.is_empty(), "{home:?}");
}

#[test]
fn a_rerun_on_another_system_is_recorded_as_such() {
    let w = World::new();
    // The red showed on a Linux node that is gone, so the rerun runs on this Mac.
    let red = red_on(RedKind::Node, "tux", "Linux");
    batch_suite::set_red_host(&w.d.store, B, "cargo", &red);
    w.rerun();
    let rows = batch_suite::read(&w.d.store, B);
    let rerun = rows
        .iter()
        .flat_map(|r| &r.segments)
        .find(|s| s.phase == "rerun")
        .expect("the rerun's segment");
    assert_eq!(rerun.system, "other", "{rows:?}");
}
