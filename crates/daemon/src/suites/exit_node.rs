// SPDX-License-Identifier: GPL-3.0-or-later

//! A landing batch's exit scripts on a free node, beside its cargo tests (decision 4723). The
//! exit tier is given last, so that its runner can read what the cargo run passed; with a node
//! free as the round starts it gains more from running at the same time, and runs every script
//! itself.

use super::*;
use crate::batch_suite::{RedHost, RedKind};
use crate::place::{Mode, Place, Source};

/// The exit suite of a round as it goes to a node.
pub(super) struct Beside {
    /// Its place among the round's suites.
    pub index: usize,
    pub node: String,
    /// The node's unit, held until the run ends.
    pub lease: crate::sched::Lease,
}

/// Where one suite run of a round goes.
pub(super) enum Sent {
    /// Where placement says.
    AsPlaced,
    /// To that node or nowhere, so a node that gives no result is told to the round.
    Node(Box<Cover>),
    /// On this Mac: the run that follows a node that gave nothing.
    Here,
}

impl Sent {
    pub fn node(node: &str, giver: crate::sched::Giver) -> Sent {
        Sent::Node(Box::new(Cover {
            giver: Some(giver),
            pin: Some(RedHost {
                kind: RedKind::Node,
                name: node.to_string(),
                os: String::new(),
            }),
            ..Default::default()
        }))
    }
}

/// The cover of [`Sent::Here`]: this Mac, under what the batch holds.
pub(super) fn here(mut cover: Cover) -> Cover {
    cover.pin = Some(RedHost {
        kind: RedKind::Mac,
        name: "this Mac".into(),
        os: String::new(),
    });
    cover
}

/// The exit suite to send to a node as the round starts, with the node's unit taken. `None`:
/// not a landing batch's round with both suites still to run, the exit suite already goes off
/// this Mac or may not leave it, or no node has a unit free now. Nothing waits.
#[allow(clippy::too_many_arguments)]
pub(super) fn pick(
    d: &Arc<Daemon>,
    project: &str,
    def: &Definition,
    suites: &[String],
    concurrent: &[bool],
    tree: &Tree,
    members: &Members,
    cover: &BatchCover,
    id_prefix: &str,
) -> Option<Beside> {
    let batch = crate::batch_home::batch_of(id_prefix)?;
    let to_run = |name: &str| {
        !evidence::proven(d, tree, name)
            && cover.builds.unbuilt(name).is_none()
            && members.stop_running(d, name).is_none()
    };
    if !suites.iter().any(|s| s == CARGO_SUITE) || !to_run(CARGO_SUITE) {
        return None;
    }
    let (index, suite) = suites.iter().enumerate().find_map(|(i, name)| {
        let suite = def.testing.suite(name)?;
        (is_exit_runner(suite) && !concurrent[i] && to_run(name)).then_some((i, suite))
    })?;
    let facts = crate::place::facts_for(d, project, None, suite);
    if facts.effective().0 == Mode::Local
        || facts.suite_github_only
        || crate::place::shared_stay(&facts).is_some()
    {
        return None;
    }
    crate::nodes::await_first_poll(d);
    let (rooms, _) = crate::nodes::rooms_for(d, project, Some(suite));
    let home = crate::batch_home::get(&d.cfg.data_dir, project, batch).map(|h| h.nid);
    // A suite of the round that is bound for a node has not taken its unit yet: leave it one.
    let spoken_for = |nid: &str| {
        suites
            .iter()
            .zip(concurrent)
            .filter(|(_, c)| **c)
            .filter_map(|(name, _)| def.testing.suite(name))
            .filter(|s| {
                if crate::place::batch_suite_on_node(d, project, batch, s, None) {
                    return home.as_deref() == Some(nid);
                }
                matches!(
                    crate::remote::run_place(
                        d,
                        project,
                        None,
                        Some(s),
                        &s.command,
                        crate::remote::Kind::Suite
                    ),
                    crate::remote::RunPlace::Node { nid: to, .. }
                        if to == nid || crate::place::wait_for(&to).is_some()
                )
            })
            .count() as u32
    };
    let free: Vec<_> = rooms
        .into_iter()
        .filter(|r| r.free > spoken_for(&r.nid))
        .collect();
    let room = free
        .iter()
        .find(|r| Some(&r.nid) == home.as_ref())
        .or_else(|| crate::place::best_node(&free))?;
    let lease = crate::remote::take_node_units_up_to(
        d,
        project,
        None,
        &crate::nodes::resource(&room.nid),
        1,
        &format!("batch {id_prefix} {} beside cargo-workspace", suite.name),
    )?;
    crate::batch_suite::placed(
        d,
        project,
        id_prefix,
        &suite.name,
        &Place::Node {
            nid: room.nid.clone(),
            name: room.name.clone(),
            from: Source::Global,
            why: "free, to run beside cargo-workspace".into(),
        },
    );
    Some(Beside {
        index,
        node: room.name.clone(),
        lease,
    })
}
