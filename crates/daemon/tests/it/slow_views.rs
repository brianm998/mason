// SPDX-License-Identifier: GPL-3.0-or-later

//! s4251: views that take long to reach a monitor are kept with their three parts, logged at
//! most once a minute per kind, and a long store read is named. Durations are injected.

use crate::support;
use mason_core::health::{judge, Facts, Limits, Severity};
use mason_daemon::config::DaemonConfig;
use mason_daemon::slow_views::{Sample, SlowViews, Why};
use mason_daemon::Daemon;
use mason_protocol::client::Client;
use mason_protocol::{server_message, Encoding};
use mason_store::Hold;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const MINUTE: u64 = 60_000;

fn demo() -> (Arc<Daemon>, DaemonDir) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = DaemonConfig::new(
        dir.path().join("d"),
        dir.path().join("c"),
        bin("mason-step-host", "step-host"),
        bin("mason-adapters", "mason-mcp"),
    );
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    mason_landing::git::keep_global_config();
    let d = Daemon::start_demo(cfg).unwrap();
    let dir = DaemonDir::new(&d, dir);
    (d, dir)
}

fn serve(d: &Arc<Daemon>) -> u16 {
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
    support::remember_secret(port, d);
    port
}

fn sample(kind: &str, queue: u64, store: u64, build: u64) -> Sample {
    Sample {
        kind: kind.into(),
        project: "disk_free".into(),
        why: Why::ProjectChange,
        page: true,
        queue: Duration::from_millis(queue),
        store: Duration::from_millis(store),
        build: Duration::from_millis(build),
        holder: Some(Hold {
            call: "Store::releases".into(),
            thread: "view-1".into(),
            held: Duration::from_millis(store),
        }),
    }
}

fn wait_for_snapshot(c: &mut Client) {
    // The bound only turns a snapshot that is never sent into a failure.
    wait_for("the snapshot", 60, || {
        matches!(
            c.recv(Duration::from_millis(100)).unwrap(),
            Some(m) if matches!(m.body, Some(server_message::Body::Snapshot(_)))
        )
    });
}

#[test]
fn a_slow_view_is_recorded_with_its_three_parts() {
    let views = SlowViews::default();
    let line = views
        .record(MINUTE, sample("Landing", 1_000, 2_500, 500))
        .expect("logged");
    assert_eq!(
        line,
        "slow view Landing (disk_free, project change): 4.0 s: queue 1.0 s, store 2.5 s, \
         build 0.5 s; longest read Store::releases on view-1 (2.5 s)"
    );
    let v = views.json(MINUTE);
    let r = &v["recent"][0];
    assert_eq!(
        (
            &r["queue_ms"],
            &r["store_ms"],
            &r["build_ms"],
            &r["total_ms"]
        ),
        (&1_000.into(), &2_500.into(), &500.into(), &4_000.into())
    );
    assert_eq!(r["holder"]["call"], "Store::releases");
    assert_eq!(v["kinds"][0]["p95_ms"], 4_000);
    assert_eq!(v["lines"].as_array().unwrap().len(), 2, "{v}");

    // The socket records what it hands over: every view is slow with no threshold.
    let (d, _dir) = demo();
    d.slow_views.set_threshold(Duration::ZERO);
    let port = serve(&d);
    let mut c = support::connect(port, Encoding::Json).unwrap();
    c.hello(0, false).unwrap();
    wait_for_snapshot(&mut c);
    let v = d.slow_views.json(mason_daemon::daemon::now_ms());
    let recent = v["recent"].as_array().unwrap();
    assert!(!recent.is_empty(), "{v}");
    for r in recent {
        assert_eq!(r["why"], "snapshot", "{r}");
        let part = |k: &str| r[k].as_u64().unwrap();
        // Each is cut to whole milliseconds on its own.
        let sum = part("queue_ms") + part("store_ms") + part("build_ms");
        assert!(part("total_ms").abs_diff(sum) <= 3, "{r}");
    }
}

#[test]
fn a_fast_view_is_not_recorded() {
    let views = SlowViews::default();
    assert_eq!(
        views.record(MINUTE, sample("Landing", 500, 500, 1_000)),
        None
    );
    let v = views.json(MINUTE);
    assert!(v["recent"].as_array().unwrap().is_empty(), "{v}");
    assert!(v["lines"].as_array().unwrap().is_empty(), "{v}");
    // It still counts in the hour's figures, until it is an hour old.
    assert_eq!(v["kinds"][0]["count"], 1);
    assert!(views.json(62 * MINUTE)["kinds"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn slow_view_lines_are_limited_per_kind() {
    let views = SlowViews::default();
    let slow = |kind| sample(kind, 1_000, 1_000, 1_000);
    assert!(views.record(MINUTE, slow("Landing")).is_some());
    assert_eq!(views.record(MINUTE + 1, slow("Landing")), None);
    assert_eq!(views.record(MINUTE + 2, slow("Landing")), None);
    assert!(views.record(MINUTE + 3, slow("Sidebar")).is_some());
    let next = views.record(2 * MINUTE, slow("Landing")).unwrap();
    assert!(next.ends_with("(2 more of this kind left out)"), "{next}");
    // All of them are kept, the last 50.
    for i in 0..60 {
        views.record(3 * MINUTE + i, slow("Home"));
    }
    let v = views.json(4 * MINUTE);
    assert_eq!(v["recent"].as_array().unwrap().len(), 50);
}

#[test]
fn a_page_slow_for_ten_minutes_is_a_finding() {
    let views = SlowViews::default();
    for m in 1..=10 {
        views.record(m * MINUTE, sample("Landing", 2_000, 2_000, 2_000));
    }
    assert!(views.slow_pages(10 * MINUTE).is_empty(), "not yet");
    views.record(11 * MINUTE, sample("Landing", 2_000, 2_000, 2_000));
    let slow_pages = views.slow_pages(11 * MINUTE);
    assert_eq!(slow_pages, [("Landing".to_string(), 6_000)]);
    let facts = Facts {
        slow_pages,
        ..Default::default()
    };
    let found = judge(&facts, &Limits::default());
    let f = found
        .iter()
        .find(|f| f.key == "daemon:slow-view:Landing")
        .expect("a finding");
    assert_eq!(f.severity, Severity::Warn);
    // Off screen, nothing new is built and the finding goes.
    assert!(views.slow_pages(30 * MINUTE).is_empty());
}

#[test]
fn a_long_store_read_is_named() {
    let (d, _dir) = demo();
    d.store.set_long_read_limit(Duration::ZERO);
    let d2 = d.clone();
    std::thread::Builder::new()
        .name("slow-reader".into())
        .spawn(move || {
            d2.store.releases(None, None).unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
    let long = d.store.long_reads();
    assert!(
        long.iter()
            .any(|h| h.thread == "slow-reader" && h.call == "Store::releases"),
        "{long:?}"
    );
}
