// SPDX-License-Identifier: GPL-3.0-or-later

//! The clock events are stamped from and announcements that survive a restart (task 2406,
//! decision 2398). (a) A future-stamped event in the log raises an alert and new events carry
//! the real time. (b) A build made ready while the switch could not post (the state a daemon
//! killed between the append and the POST leaves) is posted once at the next start. (c) A
//! second start posts nothing. (d) A webhook that fails every try is retried by `retry_pass`
//! at an injected time and recorded on success, and given up, with an alert, after the limit.
//! The `exit_` tests are run by scripts/exit/s2623.sh.

use crate::support::*;
use mason_core::*;
use mason_daemon::{announce, attention, Daemon};
use mason_store::Store;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type Received = Arc<Mutex<Vec<String>>>;

/// A receiver that answers 503 to the first `fail` requests and 200 to the rest; only the 200
/// ones are kept.
fn receiver(fail: usize) -> (String, Received) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hook/SECRETPART1234", l.local_addr().unwrap());
    let got: Received = Arc::default();
    let g = got.clone();
    let seen = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut buf = vec![];
            let mut chunk = [0u8; 4096];
            let mut body_text = String::new();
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
                        body_text = body.to_string();
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let ok = seen.fetch_add(1, Ordering::SeqCst) >= fail;
            if ok {
                g.lock().unwrap().push(body_text);
            }
            let status = if ok { "200 OK" } else { "503 Unavailable" };
            let _ = s.write_all(
                format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            );
        }
    });
    (url, got)
}

fn count(got: &Received) -> usize {
    got.lock().unwrap().len()
}

fn project(s: &Scratch, url: &str, switches: &str) {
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
}

fn scratch(url: &str, switches: &str) -> (Scratch, Arc<Daemon>) {
    let s = Scratch::new("true", json!({"steps": {}}));
    project(&s, url, switches);
    let d = s.start();
    (s, d)
}

/// Build 1 of train `app` exists and is ready.
fn ready_build(d: &Arc<Daemon>) {
    let pid = d.project_id_by_name("scratch").unwrap();
    d.emit(EventKind::ReleaseBuildCreated {
        project: pid,
        train: "app".into(),
        build: 1,
        version: "1.2.0".into(),
        tag: "v1.2.0-1".into(),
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
        train: "app".into(),
        build: 1,
        outcome: ReleaseOutcome::Ready,
        errors: vec![],
    })
    .unwrap();
}

#[test]
fn exit_a_future_stamp_raises_an_alert_and_new_events_carry_real_time() {
    let (s, d) = scratch("http://127.0.0.1:9/x", "ready = false");
    drop(d);
    let future = mason_daemon::daemon::now_ms() + 3 * 365 * 86_400_000;
    {
        let store = Store::open(s.data_dir.join("store.db")).unwrap();
        store
            .append(Event {
                at: Timestamp(future),
                kind: EventKind::Tick,
            })
            .unwrap();
    }
    let d = s.start();
    let alerts = attention::alerts_now(&d);
    let a = alerts
        .iter()
        .find(|(k, _, _)| k == "clock:future")
        .unwrap_or_else(|| panic!("no clock alert in {alerts:?}"));
    assert!(a.2.contains("age-based checks"), "{}", a.2);
    assert!(a.2.contains("paused until the clock catches up"), "{}", a.2);
    let year = mason_daemon::hostloss::utc_text(future);
    assert!(a.2.contains(&year[..16]), "names the future time: {}", a.2);

    d.emit(EventKind::Tick).unwrap();
    let events = d.store.read_since(0, 100_000).unwrap();
    let last = events.last().unwrap().event.at.0;
    assert!(
        last < future,
        "the new event is not stamped after the future one: {last}"
    );
}

#[test]
fn exit_a_ready_build_the_restart_cut_off_is_posted_once() {
    let (url, got) = receiver(0);
    // The switch is off while the build becomes ready: no post is made, as when the daemon
    // died between the append and the POST.
    let (s, d) = scratch(&url, "ready = false");
    ready_build(&d);
    drop(d);
    assert_eq!(count(&got), 0);
    project(&s, &url, "ready = true");
    let d = s.start();
    wait_for("the post at start", 20, || count(&got) == 1);
    wait_for("the dedupe file", 20, || {
        announce::announced(&d.cfg.data_dir).contains("ready:scratch:v1.2.0-1")
    });
    wait_for("the posts to end", 20, || {
        announce::in_flight(&d.cfg.data_dir) == 0
    });
    drop(d);
    // A second start posts nothing; the start pass has claimed or skipped by the time it returns.
    let d = s.start();
    wait_for("the posts to end", 20, || {
        announce::in_flight(&d.cfg.data_dir) == 0
    });
    assert_eq!(count(&got), 1, "a second start posts nothing");
    drop(d);
}

#[test]
fn exit_a_failing_webhook_is_retried_by_the_sweeper_pass_then_given_up() {
    announce::set_backoff_ms(1);
    // Three failures use up the first post; the first retry gets through.
    let (url, got) = receiver(3);
    let (_s, d) = scratch(&url, "ready = true");
    ready_build(&d);
    wait_for("the post to be waiting", 20, || {
        announce::waiting(&d.cfg.data_dir) == 1
    });
    assert_eq!(count(&got), 0);
    let dir = d.cfg.data_dir.clone();
    announce::retry_pass(&d, 1);
    assert_eq!(count(&got), 0, "not before its time");
    announce::retry_pass(&d, 10_u64.pow(13));
    assert_eq!(count(&got), 1);
    assert_eq!(announce::waiting(&dir), 0);
    assert!(announce::announced(&dir).contains("ready:scratch:v1.2.0-1"));
    announce::retry_pass(&d, 2 * 10_u64.pow(13));
    assert_eq!(count(&got), 1, "recorded, so not posted again");

    // A receiver that never answers: five retries, then an owner alert.
    let (url, got) = receiver(usize::MAX);
    let (_s2, d2) = scratch(&url, "ready = true");
    ready_build(&d2);
    wait_for("the post to be waiting", 20, || {
        announce::waiting(&d2.cfg.data_dir) == 1
    });
    for i in 1..=announce::MAX_RETRIES as u64 {
        assert!(attention::alerts_now(&d2)
            .iter()
            .all(|(k, _, _)| !k.starts_with("announce:")));
        announce::retry_pass(&d2, i * 10_u64.pow(14));
    }
    assert_eq!(announce::waiting(&d2.cfg.data_dir), 0);
    assert_eq!(count(&got), 0);
    assert!(
        attention::alerts_now(&d2)
            .iter()
            .any(|(k, _, t)| k == "announce:ready:scratch:v1.2.0-1" && t.contains("given up")),
        "{:?}",
        attention::alerts_now(&d2)
    );
    assert!(!announce::announced(&d2.cfg.data_dir).contains("ready:scratch:v1.2.0-1"));
}
