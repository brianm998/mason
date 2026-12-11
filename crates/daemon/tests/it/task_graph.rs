// SPDX-License-Identifier: GPL-3.0-or-later

//! The TASK_GRAPH view (#2091): subscribed for one project with two blocked tasks, it carries
//! the nodes, the blocker edges and the zones, and a new task resends it.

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

fn file(d: &Arc<Daemon>, title: &str, after: Vec<TaskId>) -> TaskId {
    file_with(d, title, after, Priority::Normal)
}

fn file_with(d: &Arc<Daemon>, title: &str, after: Vec<TaskId>, priority: Priority) -> TaskId {
    file_body(d, title, "", after, priority)
}

fn file_body(
    d: &Arc<Daemon>,
    title: &str,
    body: &str,
    after: Vec<TaskId>,
    priority: Priority,
) -> TaskId {
    let pid = d.project_id_by_name("scratch").unwrap();
    let a = d
        .emit(EventKind::TaskFiled {
            project: pid,
            title: title.into(),
            body: body.into(),
            priority,
            trust: TrustSource::Owner,
            explored: false,
            proposed: false,
            blockers: after,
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

/// Read until a task graph with at least `nodes` nodes arrives.
fn graph_with(c: &mut Client, nodes: usize) -> TaskGraphView {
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
            if let Some(Body::TaskGraph(g)) = v.body {
                if g.nodes.len() >= nodes {
                    return g;
                }
            }
        }
    }
    panic!("no task graph with {nodes} nodes");
}

#[test]
fn the_graph_view_carries_nodes_edges_and_zones_and_follows_changes() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let a = file(&d, "first", vec![]);
    let b = file(&d, "second", vec![a]);
    let c2 = file(&d, "third", vec![a]);
    let port = serve(&d);

    let mut c = support::connect(port, Encoding::Json).unwrap();
    c.hello(0, false).unwrap();
    c.subscribe(&[ViewKind::TaskGraph], "scratch", 0).unwrap();
    let g = graph_with(&mut c, 3);
    assert_eq!(g.project, "scratch");
    let mut slots: Vec<u32> = g.nodes.iter().map(|n| n.slot).collect();
    slots.sort();
    assert_eq!(slots, vec![0, 1, 2]);
    let ids: Vec<u64> = g.nodes.iter().map(|n| n.id).collect();
    for id in [a.0, b.0, c2.0] {
        assert!(ids.contains(&id));
    }
    assert_eq!(g.edges.len(), 2);
    for e in &g.edges {
        assert_eq!(e.from, a.0);
        assert!(ids.contains(&e.to));
    }
    assert!(g.nodes.iter().all(|n| n.status == "waiting"));
    assert_eq!(g.zones.len(), 1);
    assert_eq!(g.zones[0].title, "Queued");
    assert_eq!((g.zones[0].first_slot, g.zones[0].last_slot), (0, 2));
    assert_eq!(g.zones[0].count, 3);

    // A change resends it.
    file(&d, "fourth", vec![]);
    let g = graph_with(&mut c, 4);
    assert_eq!(g.nodes.len(), 4);
}

#[test]
fn a_landed_task_is_left_out_and_counted_and_lanes_run_by_priority() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let low = file_with(&d, "low", vec![], Priority::Low);
    let urgent = file_with(&d, "urgent", vec![], Priority::Urgent);
    let done = file(&d, "done", vec![]);
    d.emit(EventKind::ClosedNoChange {
        task: done,
        reason: "test".into(),
    })
    .unwrap();
    assert_eq!(state_of(&d, done), State::Landed);
    let port = serve(&d);

    let mut c = support::connect(port, Encoding::Json).unwrap();
    c.hello(0, false).unwrap();
    c.subscribe(&[ViewKind::TaskGraph], "scratch", 0).unwrap();
    let g = graph_with(&mut c, 2);
    assert_eq!(g.nodes.len(), 2);
    assert!(g.nodes.iter().all(|n| n.id != done.0));
    assert_eq!(g.landed_count, 1);
    let lane = |id: TaskId| g.nodes.iter().find(|n| n.id == id.0).unwrap().lane;
    assert!(lane(urgent) < lane(low));
    assert_eq!(g.bands.len(), 2);
    assert_eq!(g.bands[0].priority, "urgent");
}

#[test]
fn a_card_lists_every_blocker_and_a_summary() {
    let s = Scratch::new("true", json!({"steps": {}}));
    s.write_project("scratch", "true", "");
    let d = s.start();
    mason_daemon::attention::pause(&d, "", "claims", "test", 3600).unwrap();
    let done = file(&d, "done", vec![]);
    d.emit(EventKind::ClosedNoChange {
        task: done,
        reason: "test".into(),
    })
    .unwrap();
    let open = file(&d, "open", vec![]);
    let blocked = file_body(
        &d,
        "blocked",
        "## Problem\nthe  card is thin\n\nsecond paragraph",
        vec![done, open],
        Priority::Normal,
    );
    let port = serve(&d);

    let mut c = support::connect(port, Encoding::Json).unwrap();
    c.hello(0, false).unwrap();
    c.subscribe(&[ViewKind::TaskGraph], "scratch", 0).unwrap();
    let g = graph_with(&mut c, 2);
    assert!(g.nodes.iter().all(|n| n.id != done.0));
    let n = g.nodes.iter().find(|n| n.id == blocked.0).unwrap();
    assert_eq!(n.needs.len(), 2);
    assert_eq!(n.needs[0].id, done.0);
    assert_eq!(n.needs[0].state, "landed");
    assert_eq!(n.needs[0].title, "done");
    assert_eq!(n.needs[1].id, open.0);
    assert_eq!(n.needs[1].state, "queued");
    assert_eq!(n.needs[1].project, "scratch");
    assert_eq!(n.summary, "Problem the card is thin");
}
