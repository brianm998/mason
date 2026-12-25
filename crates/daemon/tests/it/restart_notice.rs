// SPDX-License-Identifier: GPL-3.0-or-later

//! Task 2987: before a planned restart every monitor session is sent a `Restarting` frame, so the
//! monitors count down instead of reporting a lost daemon. Nothing here asserts a duration: the
//! two-second flush bound is not tested, and the announcer returns once the sessions have sent.

use crate::support;
use mason_daemon::config::DaemonConfig;
use mason_daemon::Daemon;
use mason_protocol::client::Client;
use mason_protocol::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

fn live() -> (Arc<Daemon>, u16, DaemonDir) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = DaemonConfig::new(
        dir.path().join("d"),
        dir.path().join("c"),
        bin("mason-step-host", "step-host"),
        bin("mason-adapters", "mason-mcp"),
    );
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    mason_landing::git::keep_global_config();
    let d = Daemon::start(cfg).unwrap();
    let dir = DaemonDir::new(&d, dir);
    let d2 = d.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = rt.block_on(mason_daemon::http::serve(d2));
    });
    let info = d.cfg.info_path();
    let mut port = 0;
    wait_for("the socket to be served", 20, || {
        std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v["port"].as_u64())
            .map(|p| port = p as u16)
            .is_some()
    });
    support::remember_secret(port, &d);
    (d, port, dir)
}

fn client(port: u16) -> Client {
    let mut c = support::connect(port, Encoding::Json).unwrap();
    c.hello(0, false).unwrap();
    c
}

/// Read until a `Restarting` frame comes; `None` if the connection closed or time ran out first.
fn restarting(c: &mut Client) -> Option<Restarting> {
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end {
        match c.recv(Duration::from_millis(100)) {
            Ok(Some(ServerMessage {
                body: Some(server_message::Body::Restarting(r)),
            })) => return Some(r),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

#[test]
fn a_planned_stop_sends_restarting_to_every_session_before_closing() {
    let (d, port, _dir) = live();
    let mut a = client(port);
    let mut b = client(port);
    let told = mason_daemon::restart_notice::announce(
        &d,
        "stop",
        "",
        mason_daemon::restart_notice::FLUSH_BOUND,
    );
    assert_eq!(told, 2);
    for c in [&mut a, &mut b] {
        let r = restarting(c).expect("a Restarting frame");
        assert_eq!(r.reason, "stop");
        assert!(r.planned_downtime_ms >= 10_000, "{r:?}");
        assert!(r.expected_back_ms > 0);
    }
}

#[test]
fn a_takeover_sends_restarting_with_the_new_build() {
    let (d, port, _dir) = live();
    let mut c = client(port);
    // No runtime of that name exists, so the exec fails and take_over returns, after it has told
    // the monitors.
    let sha = "0123456789abcdef";
    let why = mason_daemon::update::drain_and_take_over(&d, sha, true);
    assert!(!why.is_empty());
    let r = restarting(&mut c).expect("a Restarting frame");
    assert_eq!(r.reason, "update");
    assert_eq!(r.to, sha);
}
