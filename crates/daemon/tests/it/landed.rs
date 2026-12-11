// SPDX-License-Identifier: GPL-3.0-or-later

//! The LANDED view: subscribed for a scratch project with two landed tasks and one queued, it has
//! one column with the two landed cards, newest first, and no queued task.

use crate::support;
use mason_core::*;
use mason_daemon::Daemon;
use mason_protocol::client::Client;
use mason_protocol::view::Body;
use mason_protocol::*;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

fn file(d: &Arc<Daemon>, title: &str) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: vec![],
            not_before: None,
        })
        .unwrap();
    a.effects
        .iter()
        .find_map(|e| match e {
            Effect::TaskCreated { task } => Some(*task),
            _ => None,
        })
        .unwrap()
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

/// Read until a landed view with a column of at least `cards` cards arrives.
fn landed_with(c: &mut Client, cards: usize) -> LandedView {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        let Some(m) = c.recv(Duration::from_millis(100)).unwrap() else {
            continue;
        };
        let views = match m.body {
            Some(server_message::Body::View(u)) => u.view.into_iter().collect(),
            Some(server_message::Body::Snapshot(s)) => s.views,
            _ => vec![],
        };
        for v in views {
            if let Some(Body::Landed(l)) = v.body {
                let n: usize = l
                    .columns
                    .iter()
                    .flat_map(|c| &c.groups)
                    .map(|g| g.cards.len())
                    .sum();
                if n >= cards {
                    return l;
                }
            }
        }
    }
    panic!("no landed view with {cards} cards");
}

#[test]
fn the_landed_view_lists_landed_tasks_newest_first_and_not_queued_ones() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let a = file(&d, "first");
    let b = file(&d, "second");
    let queued = file(&d, "third");
    for t in [a, b] {
        d.emit(EventKind::ClosedNoChange {
            task: t,
            reason: "done".into(),
        })
        .unwrap();
        // Distinct landing times.
        std::thread::sleep(Duration::from_millis(20));
    }
    let port = serve(&d);

    let mut c = support::connect(port, Encoding::Json).unwrap();
    c.hello(0, false).unwrap();
    c.subscribe(&[ViewKind::Landed], "scratch", 0).unwrap();
    let l = landed_with(&mut c, 2);
    assert_eq!(l.project, "scratch");
    assert_eq!(l.columns.len(), 1);
    assert_eq!(l.columns[0].project, "scratch");
    assert_eq!(l.columns[0].groups.len(), 1);
    assert_eq!(l.columns[0].groups[0].release, "");
    let ids: Vec<u64> = l.columns[0].groups[0].cards.iter().map(|c| c.id).collect();
    assert_eq!(ids, vec![b.0, a.0]);
    assert!(!ids.contains(&queued.0));
    assert_eq!(l.columns[0].hidden, 0);
}
