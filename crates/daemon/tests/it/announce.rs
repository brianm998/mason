// SPDX-License-Identifier: GPL-3.0-or-later

//! Announcements (task 1706, decision 1826) against a loopback receiver: one post per ready
//! build (none for a failed one), once per tag across a replay and a restart, one per build
//! made public, nothing when the switch is off, and no URL in what a failing post says. The
//! `exit_` test is run by scripts/exit/s2051.sh.

use crate::support::*;
use mason_adapter_api::http::Curl;
use mason_core::*;
use mason_daemon::{announce, Daemon};
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Received = Arc<Mutex<Vec<String>>>;

fn receiver() -> (String, Received) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hook/SECRETPART1234", l.local_addr().unwrap());
    let got: Received = Arc::default();
    let g = got.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut buf = vec![];
            let mut chunk = [0u8; 4096];
            loop {
                let n = s.read(&mut chunk).unwrap_or(0);
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let want: usize = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if body.len() >= want {
                        g.lock().unwrap().push(body.to_string());
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let _ =
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (url, got)
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A scratch world whose project announces train `app` to `url` (read from a file).
fn world(url: &str, switches: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    let hook = s.root.path().join("hook.url");
    std::fs::write(&hook, format!("{url}\n")).unwrap();
    s.write_project(
        "scratch",
        "true",
        &format!(
            "[announce.app]\nwebhook = \"file:{}\"\n{switches}\n",
            hook.display()
        ),
    );
    let d = s.start();
    (s, d)
}

fn created(d: &Arc<Daemon>, build: u64) -> ProjectId {
    let pid = d.project_id_by_name("scratch").unwrap();
    d.emit(EventKind::ReleaseBuildCreated {
        project: pid,
        train: "app".into(),
        build,
        version: "1.2.0".into(),
        tag: format!("v1.2.0-{build}"),
        base_sha: "abc".into(),
        trigger: "owner".into(),
        previous_build: None,
        last_public: None,
        landed: 1,
        incoming: 0,
        log_path: "/tmp/x.log".into(),
    })
    .unwrap();
    pid
}

fn outcome_event(pid: ProjectId, build: u64, o: ReleaseOutcome) -> EventKind {
    EventKind::ReleaseOutcomeRecorded {
        project: pid,
        train: "app".into(),
        build,
        outcome: o,
        errors: vec![],
    }
}

fn outcome(d: &Arc<Daemon>, pid: ProjectId, build: u64, o: ReleaseOutcome) {
    d.emit(outcome_event(pid, build, o)).unwrap();
}

fn visibility(d: &Arc<Daemon>, pid: ProjectId, build: u64, v: ReleaseVisibility) {
    d.emit(EventKind::ReleaseVisibilityChanged {
        project: pid,
        train: "app".into(),
        build,
        visibility: v,
        observed: "seen".into(),
    })
    .unwrap();
}

/// Every post that was started has ended.
fn settled(d: &Arc<Daemon>) {
    wait_for("the posts to end", || {
        announce::in_flight(&d.cfg.data_dir) == 0
    });
}

fn count(got: &Received) -> usize {
    got.lock().unwrap().len()
}

#[test]
fn a_ready_build_posts_once_and_a_failed_one_posts_nothing() {
    let (url, got) = receiver();
    let (_s, d) = world(&url, "ready = true");
    let pid = created(&d, 1);
    d.emit(EventKind::ReleaseArtifactRecorded {
        project: pid,
        train: "app".into(),
        build: 1,
        name: "testflight".into(),
        location: "x".into(),
    })
    .unwrap();
    outcome(&d, pid, 1, ReleaseOutcome::Ready);
    wait_for("the ready post", || count(&got) == 1);
    let b = got.lock().unwrap()[0].clone();
    assert!(
        b.contains("is ready for testers") && b.contains("v1.2.0-1"),
        "{b}"
    );
    assert!(b.contains("testflight"), "{b}");

    for (n, o) in [
        ReleaseOutcome::FailedBeforeUpload,
        ReleaseOutcome::FailedAfterUpload,
        ReleaseOutcome::Unconfirmed,
        ReleaseOutcome::Cancelled,
    ]
    .into_iter()
    .enumerate()
    {
        let n = n as u64 + 2;
        created(&d, n);
        outcome(&d, pid, n, o);
    }
    settled(&d);
    assert_eq!(count(&got), 1, "failed builds post nothing");
}

#[test]
fn a_ready_tag_posts_once_across_a_replay() {
    let (url, got) = receiver();
    let (s, d) = world(&url, "ready = true");
    let pid = created(&d, 1);
    outcome(&d, pid, 1, ReleaseOutcome::Ready);
    wait_for("the post", || count(&got) == 1);
    wait_for("the dedupe file", || {
        announce::announced(&d.cfg.data_dir).contains("ready:scratch:v1.2.0-1")
    });
    // The ledger refuses a second outcome, so the replay is the hook seen again.
    announce::after_emit(&d, &outcome_event(pid, 1, ReleaseOutcome::Ready));
    settled(&d);
    assert_eq!(count(&got), 1, "the same tag is not announced twice");
    // A restart keeps the dedupe file.
    drop(d);
    let d2 = s.start();
    announce::after_emit(&d2, &outcome_event(pid, 1, ReleaseOutcome::Ready));
    settled(&d2);
    assert_eq!(count(&got), 1, "nor after a restart");
}

#[test]
fn public_posts_once_per_build_and_other_visibilities_post_nothing() {
    let (url, got) = receiver();
    let (_s, d) = world(&url, "public = true");
    let pid = created(&d, 1);
    for v in [
        ReleaseVisibility::Draft,
        ReleaseVisibility::Superseded,
        ReleaseVisibility::Discarded,
        ReleaseVisibility::Failed,
    ] {
        visibility(&d, pid, 1, v);
    }
    // "ready" is off on this train.
    outcome(&d, pid, 1, ReleaseOutcome::Ready);
    settled(&d);
    assert_eq!(count(&got), 0);
    visibility(&d, pid, 1, ReleaseVisibility::Public);
    wait_for("the public post", || count(&got) == 1);
    assert!(got.lock().unwrap()[0].contains("is now public"));
}

#[test]
fn nothing_is_posted_with_the_switches_off_or_no_table() {
    let (url, got) = receiver();
    let (_s, d) = world(&url, "ready = false\npublic = false");
    let pid = created(&d, 1);
    outcome(&d, pid, 1, ReleaseOutcome::Ready);
    visibility(&d, pid, 1, ReleaseVisibility::Public);
    // No table for this train at all.
    d.emit(EventKind::ReleaseBuildCreated {
        project: pid,
        train: "other".into(),
        build: 9,
        version: "1.0.0".into(),
        tag: "o-9".into(),
        base_sha: "abc".into(),
        trigger: "owner".into(),
        previous_build: None,
        last_public: None,
        landed: 1,
        incoming: 0,
        log_path: "/tmp/x.log".into(),
    })
    .unwrap();
    d.emit(EventKind::ReleaseOutcomeRecorded {
        project: pid,
        train: "other".into(),
        build: 9,
        outcome: ReleaseOutcome::Ready,
        errors: vec![],
    })
    .unwrap();
    settled(&d);
    assert_eq!(count(&got), 0);
}

#[test]
fn a_dead_receiver_fails_without_printing_the_url() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hook/SECRETPART1234", l.local_addr().unwrap());
    drop(l);
    announce::set_backoff_ms(10);
    let e = announce::deliver(&Curl::default(), &url, "{}", 2).unwrap_err();
    assert!(!e.permanent);
    assert!(
        !e.text.contains("SECRETPART1234") && !e.text.contains("127.0.0.1:"),
        "{}",
        e.text
    );
}

#[test]
fn exit_two_builds_one_failing_publish_the_good_one_counts_two_posts() {
    let (url, got) = receiver();
    let (_s, d) = world(&url, "ready = true\npublic = true");
    let pid = created(&d, 1);
    created(&d, 2);
    outcome(&d, pid, 2, ReleaseOutcome::FailedBeforeUpload);
    outcome(&d, pid, 1, ReleaseOutcome::Ready);
    wait_for("the ready post", || count(&got) == 1);
    visibility(&d, pid, 1, ReleaseVisibility::Public);
    wait_for("the public post", || count(&got) == 2);
    settled(&d);
    let all = got.lock().unwrap().clone();
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(
        all.iter()
            .filter(|b| b.contains("ready for testers"))
            .count(),
        1
    );
    assert_eq!(all.iter().filter(|b| b.contains("now public")).count(), 1);
}
