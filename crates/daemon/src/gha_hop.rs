// SPDX-License-Identifier: GPL-3.0-or-later

//! A test step waiting for a GitHub runner moves to a node that has room (#1956).
//!
//! Placement is decided once, when a step queues. A step placed while every node was full goes
//! to the GitHub line and, until now, stayed there however long it waited and whatever a node
//! freed meanwhile: on 2026-12-06 five test steps queued behind another project's CI while a
//! node had three free job slots. After each node status poll ([`sweep`]) the requests that wait
//! for `gha` / `gha-macos` units and have not been granted are looked at in rank order, and as
//! many as a node has free units are re-opened for that node's unit
//! ([`crate::sched::Broker::retarget_to_node`]): same request, same rank, same arrival.
//!
//! Node room is read against the node's own report (#2523): a node's free units are the broker's
//! limit less the larger of the units the broker holds and the jobs the node reports running
//! ([`crate::nodes::reconciled_free`]). Before the requests are looked at, [`sweep`] releases
//! the broker units of a node that no job of the node accounts for once that has lasted
//! `[nodes] stale_hold_grace` ([`crate::nodes::release_stale_holds`]), so a node's room is not
//! hidden by holds nothing runs under.
//!
//! Left alone, on purpose: a run GitHub has started (a runner took it) is never cancelled for a
//! node. A run that is only queued there (no runner has picked it up, `picked_ms` empty in its
//! `.remote` record) was the same until #2523: it moves too now, after `[nodes] queued_move_after`,
//! when a node has room for its suite: the run, which did no work, is cancelled and its step
//! places the suite on the node ([`crate::remote::NodeMove`], decision 2370). A node-preferring
//! run waiting for a node unit when the node is lost (not merely full) re-places through
//! [`crate::nodewait`] as before.

use crate::daemon::{now_ms, Daemon};
use std::collections::HashMap;
use std::sync::Arc;

/// One sweep: move what can move. Returns how many requests moved. Nothing happens when
/// `[nodes] prefer = "github"`, when no request is waiting for runner units, or when no node has
/// room for one. A move is not a failure or a retry and charges the task nothing: the request
/// is the same one, only asking for another unit.
pub fn sweep(d: &Arc<Daemon>) -> usize {
    crate::nodes::release_stale_holds(d, now_ms());
    let cands = d.broker.hop_candidates();
    if cands.is_empty() {
        return 0;
    }
    let mut promised: HashMap<String, u32> = HashMap::new();
    let mut moved = 0;
    for c in cands {
        let t = &c.target;
        // Only what ranks ahead of the request counts against a node's units: a lower-ranked
        // waiter never delays it, and a landing batch ranks ahead of every task's work.
        let landing = c.rank.is_landing();
        let room = crate::place::hop_room(
            d,
            &t.project,
            t.task.map(|x| x.0),
            &t.suite,
            &|nid| {
                promised.get(nid).copied().unwrap_or(0)
                    + d.broker
                        .waiting_ahead_of(&crate::nodes::resource(nid), c.rank)
            },
            // A landing batch takes a node whose units are all held by other work too: it is
            // granted the next one that frees, before it waits for a GitHub runner.
            &|nid| landing && d.broker.held_below_landing(&crate::nodes::resource(nid)),
        );
        let Some(room) = room else {
            continue;
        };
        let units = crate::remote::node_units_of(&room.nid);
        let Some(since) = d.broker.retarget_to_node(c.id, units) else {
            continue;
        };
        *promised.entry(room.nid.clone()).or_insert(0) += 1;
        moved += 1;
        let waited = now_ms().saturating_sub(since);
        let place = crate::place::moved_to_node(
            &d.cfg.data_dir.to_string_lossy(),
            &t.project,
            t.task.map(|x| x.0),
            &t.suite.name,
            &room.nid,
            &room.name,
            waited,
        );
        if let Some(task) = t.task {
            crate::step_home::move_to_node(
                &d.cfg.data_dir.to_string_lossy(),
                &t.project,
                task.0,
                &room.nid,
                &room.name,
                &format!(
                    "a request waited {} s for GitHub units and the node had room",
                    waited / 1000
                ),
            );
        }
        tracing::info!(task = ?t.task, suite = %t.suite.name, node = %room.name, "{}", place.text());
        if let Some(task) = t.task {
            let _ = d.emit(mason_core::EventKind::WaitStarted {
                task,
                on: format!(
                    "{}: {}",
                    t.suite.name,
                    match &place {
                        crate::place::Place::Node { why, .. } => why.clone(),
                        _ => String::new(),
                    }
                ),
                class: Some("environment".into()),
            });
        }
    }
    moved
}
