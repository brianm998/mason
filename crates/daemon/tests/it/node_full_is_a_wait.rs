// SPDX-License-Identifier: GPL-3.0-or-later

//! #3738: a node that answers 409 has no free job slot; the run waits for one, and only a node
//! that fails counts toward the run's limit of failures. The nodes are fakes on this machine that
//! speak the real TLS and answer the start of a job as each test says. Their last poll is seeded
//! and stays "a slot is free", as it is for runs that all saw the same free slot. Nothing here
//! asserts a duration. What is not run: a job's command (the run is stopped once a node has it).

use crate::support::*;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::any;
use axum::{Json, Router};
use mason_daemon::remote::{self, Fail, Outcome, StopWhy};
use mason_daemon::{lan, node_serve, Daemon};
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

/// What a fake node saw.
#[derive(Default)]
pub(crate) struct Seen {
    /// Jobs it was asked to start.
    pub(crate) asked: AtomicU32,
    /// Jobs it took.
    took: AtomicU32,
}

#[derive(Clone)]
struct Fake {
    seen: Arc<Seen>,
    /// What the `n`th start (from 1) is answered.
    answer: Arc<dyn Fn(u32) -> StatusCode + Send + Sync>,
}

async fn fake_node(State(f): State<Fake>, req: Request) -> axum::response::Response {
    let start = req.method() == "POST" && req.uri().path() == "/node/jobs";
    let _ = axum::body::to_bytes(req.into_body(), usize::MAX).await;
    if !start {
        return (StatusCode::OK, Json(json!({"has": []}))).into_response();
    }
    let status = (f.answer)(f.seen.asked.fetch_add(1, Ordering::SeqCst) + 1);
    if status == StatusCode::CREATED {
        f.seen.took.fetch_add(1, Ordering::SeqCst);
    }
    let why = if status == StatusCode::CONFLICT {
        "all 3 job slots are in use"
    } else {
        "the fake node is broken"
    };
    (status, Json(json!({"error": why}))).into_response()
}

/// Serve a fake node and seed it as paired, accepting, with a slot free. `answer` says how the
/// `n`th start of a job (from 1) is answered. Keep the directory while the node is used.
pub(crate) fn serve_node(
    d: &Arc<Daemon>,
    rt: &tokio::runtime::Runtime,
    nid: &str,
    answer: impl Fn(u32) -> StatusCode + Send + Sync + 'static,
) -> (Arc<Seen>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let identity = lan::load_or_create_identity(dir.path()).unwrap();
    let fp = lan::sha256_hex(&identity.0);
    let acceptor =
        tokio_rustls::TlsAcceptor::from(node_serve::server_config(identity.0, identity.1).unwrap());
    let fake = Fake {
        seen: Arc::new(Seen::default()),
        answer: Arc::new(answer),
    };
    let seen = fake.seen.clone();
    let port = rt.block_on(async {
        let l = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        let app = Router::new().fallback(any(fake_node)).with_state(fake);
        tokio::spawn(node_serve::serve(l, acceptor, app));
        port
    });
    d.nodes.seed_at(
        nid,
        nid,
        port,
        &fp,
        json!({
            "accepting": true,
            "jobs": {"max": 3, "running": 0},
            "toolchains": {"rust": ["1.96.0"], "xcode": []},
            "needs": {},
        }),
    );
    (seen, dir)
}

struct World {
    s: Scratch,
    d: Arc<Daemon>,
    rt: tokio::runtime::Runtime,
    _dirs: Vec<tempfile::TempDir>,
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
            _dirs: vec![],
        }
    }

    /// Serve a fake node and seed it as paired, accepting, with a slot free.
    fn node(
        &mut self,
        nid: &str,
        answer: impl Fn(u32) -> StatusCode + Send + Sync + 'static,
    ) -> Arc<Seen> {
        let (seen, dir) = serve_node(&self.d, &self.rt, nid, answer);
        self._dirs.push(dir);
        seen
    }

    /// Run task `task`'s command on whichever node takes it, stopping once `stop` says so. Each
    /// test names its own task: what a run waits for is kept by run id, for the whole process.
    fn run(&self, task: u64, stop: &dyn Fn() -> bool) -> Result<Outcome, Fail> {
        let spec = remote::spec_for(
            "scratch",
            &format!("t{task}r1-a"),
            None,
            "true",
            std::time::Duration::from_secs(120),
            &[],
            "node",
            "",
        );
        let base = remote::base_ref_of(&self.d, "scratch").expect("the project has a base");
        mason_daemon::node_exec::execute(
            &self.d,
            Some(&mason_daemon::place::wait_nid("")),
            &spec,
            &self.s.repo,
            &base,
            &self.s.root.path().join("logs"),
            &|| stop().then_some(StopWhy::Skipped),
            &mut |_, _| {},
        )
    }
}

fn took(seen: &Seen) -> bool {
    seen.took.load(Ordering::SeqCst) > 0
}

#[test]
fn more_than_eight_full_refusals_do_not_end_the_run() {
    let mut w = World::new();
    let seen = w.node("n1", |n| {
        if n <= 9 {
            StatusCode::CONFLICT
        } else {
            StatusCode::CREATED
        }
    });
    // What the run says it waits for, read while it runs.
    let said = RefCell::new(BTreeSet::new());
    let r = w.run(37381, &|| {
        for (_, why) in mason_daemon::nodewait::waits_with_prefix("t37381r") {
            said.borrow_mut().insert(why);
        }
        took(&seen)
    });
    assert!(matches!(r, Ok(Outcome::Stopped(_))), "{r:?}");
    assert_eq!(seen.asked.load(Ordering::SeqCst), 10);
    let said = said.into_inner();
    assert!(
        said.iter().any(|w| w.contains("every job slot is in use")),
        "{said:?}"
    );
}

#[test]
fn a_new_job_is_not_collected_into_an_earlier_runs_log() {
    // The node's output is asked for from the log's length, so a log left under the job's id
    // (a run on this machine, or an earlier job) would be joined to the new job's tail.
    let mut w = World::new();
    let seen = w.node("n1", |_| StatusCode::CREATED);
    let logs = w.s.root.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let log = logs.join("t37383r1-a.log");
    std::fs::write(&log, "an earlier run\n").unwrap();
    let r = w.run(37383, &|| took(&seen));
    assert!(matches!(r, Ok(Outcome::Stopped(_))), "{r:?}");
    assert!(!log.exists(), "the earlier log is gone");
}

#[test]
fn eight_real_failures_still_end_the_run() {
    let mut w = World::new();
    let seen = w.node("n1", |_| StatusCode::INTERNAL_SERVER_ERROR);
    // The count is what ends it; the other bound only stops a run that never does.
    let r = w.run(37382, &|| seen.asked.load(Ordering::SeqCst) > 20);
    match r {
        Err(Fail::Error(why)) => {
            assert!(why.contains("8 attempts in a row failed"), "{why}");
        }
        other => panic!("expected the run to give up, got {other:?}"),
    }
    assert_eq!(seen.asked.load(Ordering::SeqCst), 8);
}

#[test]
fn a_full_node_beside_a_broken_one_keeps_waiting() {
    let mut w = World::new();
    let full = w.node("n1", |n| {
        if n <= 9 {
            StatusCode::CONFLICT
        } else {
            StatusCode::CREATED
        }
    });
    let broken = w.node("n2", |_| StatusCode::INTERNAL_SERVER_ERROR);
    let r = w.run(37383, &|| took(&full));
    assert!(matches!(r, Ok(Outcome::Stopped(_))), "{r:?}");
    assert_eq!(full.asked.load(Ordering::SeqCst), 10);
    assert!(broken.asked.load(Ordering::SeqCst) >= 9);
}
